//! El perfil mercenario (`Docs/Mechanics/Mercenarios_Por_Contrato.md` del motor, §14): no funda ni crea Facción. Se ofrece en el tablón de su campamento, reclama sus premios y, con
//! contrato, cumple la orden vigente con los mismos comandos que un jugador. Sin orden, espera donde está. Las compañías con capitán y reponer la leva quedan para más adelante.

use contrato::v1::{self as pb, objetivo_mercenario::Tipo as Objetivo, orden::Cuerpo as O, orden_atacar, ubicacion_heroe::Donde, Punto};

use crate::{
    Fallo,
    balance as b,
    cerebro::{campamento, columna, distancia, entidades, posicion, salir_con, volver, Tipos},
    datos::Datos,
    plaza::{defender, libres, marchar_a_punto},
    runner::Contexto,
};

/// Lo que espera para repetir una orden que no le aceptaron.
const REINTENTO_MS: i64 = 3_600_000;

/// Lo que piensa un mercenario. `h` es su héroe público: el contrato y la ficha solo vienen en su propio ámbito.
pub async fn pensar<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, d: &Datos, h: pb::Heroe) -> Result<(), Fallo> {
    let clave = format!("HEROE:{}", ctx.yo);
    let propio = ctx.puerto.observar().ambitos.get(&clave).and_then(|a| {
        a.entidades.values().find_map(|c| match c {
            pb::entidad::Cuerpo::Heroe(x) if x.id == ctx.yo => Some(x.clone()),
            _ => None,
        })
    });
    let h = propio.unwrap_or(h);
    if let Some(p) = h.residencia_id.as_deref().and_then(|k| campamento(ctx.puerto.observar(), k)).and_then(|k| k.posicion) {
        ctx.memoria.base = Some(p);
    }
    match h.contrato.as_ref() {
        None => en_el_tablon(ctx, d, &h).await,
        Some(c) => match c.orden.clone() {
            None => Ok(()),
            Some(o) => cumplir(ctx, d, &h, o).await,
        },
    }
}

fn donde(h: &pb::Heroe) -> Option<&Donde> {
    h.ubicacion.as_ref().and_then(|u| u.donde.as_ref())
}

/// Sin contrato: de vuelta en su campamento, reclama lo que le deben y se ofrece.
async fn en_el_tablon<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, d: &Datos, h: &pb::Heroe) -> Result<(), Fallo> {
    let Some(casa) = h.residencia_id.clone().filter(|r| r.starts_with("camp-")) else { return Ok(()) };
    match donde(h) {
        Some(Donde::CampamentoId(k)) if *k == casa => {
            reclamar_premios(ctx, d, h).await?;
            let ofrecido = campamento(ctx.puerto.observar(), &casa).is_some_and(|k| k.tablon.iter().any(|o| o.heroe_id == ctx.yo));
            if !ofrecido {
                ctx.intentar("ofrecerse", O::OfrecerseComoMercenario(pb::OrdenOfrecerseComoMercenario {}), REINTENTO_MS).await?;
            }
            Ok(())
        }
        Some(Donde::CampamentoId(_) | Donde::AsentamientoId(_)) => a_campo(ctx, h).await.map(|_| ()),
        _ => {
            let (Some(col), Some(puerta)) = (columna(ctx.puerto.observar(), ctx.yo), ctx.memoria.base.clone()) else { return Ok(()) };
            let aqui = posicion(&col, ctx.ahora_ms);
            let parada = col.estado == pb::EstadoColumna::ColumnaEstacionada as i32;
            volver(ctx, d, &casa, &col, &puerta, &aqui, parada).await
        }
    }
}

/// Un premio de rango por cada tropa que puede: la más fuerte de su licencia. El contrato no dice qué tropas entran, así que el servidor decide y lo rechazado no se repite en 6 h.
async fn reclamar_premios<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, d: &Datos, h: &pb::Heroe) -> Result<(), Fallo> {
    if h.ficha_mercenario.as_ref().is_none_or(|f| f.premios == 0) {
        return Ok(());
    }
    let mut tropas: Vec<(u32, String)> = d.poder.iter().map(|(t, p)| (*p, t.clone())).collect();
    tropas.sort();
    for (_, tropa) in tropas.into_iter().rev() {
        let o = O::ReclamarPremioDeRango(pb::OrdenReclamarPremioDeRango { tropa_id: tropa.clone() });
        if ctx.intentar(&format!("premio:{tropa}"), o, 6 * REINTENTO_MS).await?.is_some_and(|r| r.resultado == pb::Resultado::OrdenAceptada as i32) {
            break;
        }
    }
    Ok(())
}

/// Sale al mapa con su tropa. ¿Ya estaba fuera?
async fn a_campo<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, h: &pb::Heroe) -> Result<bool, Fallo> {
    match donde(h).cloned() {
        Some(Donde::CampamentoId(k)) => {
            salir_con(ctx, &k, true, None, None).await?;
            Ok(false)
        }
        Some(Donde::AsentamientoId(p)) => {
            let escuadron_ids = libres(ctx).into_iter().map(|e| e.id).collect();
            let o = O::SalirAlMundo(pb::OrdenSalirAlMundo { asentamiento_id: p, heroe_id: ctx.yo.to_string(), escuadron_ids, carga: None });
            ctx.intentar("salir", o, REINTENTO_MS).await?;
            Ok(false)
        }
        _ => Ok(true),
    }
}

/// Dónde está lo que le han mandado, si lo sabe. Lo suyo le llega por su `HEROE`; lo enemigo, solo si lo ve.
fn punto_de<C: Tipos + ?Sized>(ctx: &Contexto<'_, C>, objetivo: &Objetivo) -> Option<Punto> {
    use pb::entidad::Cuerpo;
    let t = ctx.ahora_ms;
    if let Objetivo::Punto(p) = objetivo {
        return Some(p.clone());
    }
    entidades(ctx.puerto.observar()).find_map(|c| match (objetivo, c) {
        (Objetivo::AsentamientoId(id), Cuerpo::Asentamiento(a)) if a.id == *id => a.posicion.clone(),
        (Objetivo::AsentamientoId(id) | Objetivo::PuebloId(id), Cuerpo::FichaConocida(f)) if f.asentamiento_id == *id => f.posicion.clone(),
        (Objetivo::PuebloId(id), Cuerpo::Pueblo(p)) if p.id == *id => p.posicion.clone(),
        (Objetivo::AvanzadaId(id), Cuerpo::Avanzada(a)) if a.id == *id => a.posicion.clone(),
        (Objetivo::CaravanaId(id), Cuerpo::Caravana(k)) if k.id == *id => k.posicion.clone(),
        (Objetivo::CampamentoId(id), Cuerpo::CampamentoBandidos(b)) if b.id == *id => b.posicion.clone(),
        (Objetivo::EjercitoId(id), Cuerpo::Ejercito(e)) if e.id == *id => Some(posicion(e, t)),
        _ => None,
    })
}

/// Va a `destino`. ¿Ha llegado?
async fn ir<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, d: &Datos, destino: &Punto) -> Result<bool, Fallo> {
    let Some(col) = columna(ctx.puerto.observar(), ctx.yo) else { return Ok(false) };
    if distancia(&posicion(&col, ctx.ahora_ms), destino) <= d.radio_encuentro {
        return Ok(true);
    }
    if col.estado == pb::EstadoColumna::ColumnaEstacionada as i32 {
        marchar_a_punto(ctx, destino.clone()).await?;
    }
    Ok(false)
}

/// No sabe dónde está su objetivo enemigo: lo busca en espiral alrededor de su campamento base hasta que lo vea.
async fn buscar<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>) -> Result<(), Fallo> {
    let (Some(col), Some(casa)) = (columna(ctx.puerto.observar(), ctx.yo), ctx.memoria.base.clone()) else { return Ok(()) };
    if col.estado != pb::EstadoColumna::ColumnaEstacionada as i32 {
        return Ok(());
    }
    let paso = ctx.memoria.busqueda % b::TRAMOS_BUSCANDO_ESTANO;
    ctx.memoria.busqueda += 1;
    let radio = (b::BUSQUEDA_RADIO_INICIAL + paso as i64 * b::BUSQUEDA_RADIO_POR_TRAMO) as f64;
    let angulo = ((paso * b::BUSQUEDA_GIRO) as f64).to_radians();
    marchar_a_punto(ctx, Punto { x: casa.x + (radio * angulo.cos()) as i64, y: casa.y + (radio * angulo.sin()) as i64 }).await
}

/// Cumple la orden vigente.
async fn cumplir<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, d: &Datos, h: &pb::Heroe, orden: pb::OrdenMercenario) -> Result<(), Fallo> {
    let Some(objetivo) = orden.objetivo.and_then(|o| o.tipo) else { return Ok(()) };
    let yo = ctx.yo.to_string();
    if orden.tipo == "guardar" {
        if let Objetivo::AsentamientoId(p) = &objetivo {
            if matches!(donde(h), Some(Donde::AsentamientoId(x)) if x == p) {
                return Ok(());
            }
        }
        if defender(ctx).await? {
            return Ok(());
        }
    }
    if orden.tipo == "unirse" {
        if let Objetivo::ConvocatoriaId(c) = &objetivo {
            let escuadron_ids = libres(ctx).into_iter().map(|e| e.id).collect();
            ctx.intentar(&format!("convocatoria:{c}"), O::UnirseAConvocatoria(pb::OrdenUnirseAConvocatoria { heroe_id: yo, convocatoria_id: c.clone(), escuadron_ids, carga: None }), REINTENTO_MS).await?;
            return Ok(());
        }
    }
    if !a_campo(ctx, h).await? {
        return Ok(());
    }
    let Some(sitio) = punto_de(ctx, &objetivo) else {
        return if orden.tipo == "atacar" { buscar(ctx).await } else { Ok(()) };
    };
    ctx.memoria.busqueda = 0;
    if !ir(ctx, d, &sitio).await? {
        return Ok(());
    }
    match (orden.tipo.as_str(), objetivo) {
        ("guardar", Objetivo::AsentamientoId(p)) => {
            ctx.intentar(&format!("guardar:{p}"), O::Guarnecer(pb::OrdenGuarnecer { asentamiento_id: p.clone(), heroe_id: yo }), REINTENTO_MS).await?;
        }
        ("guardar", Objetivo::CaravanaId(k)) => {
            let escuadron_ids = libres(ctx).into_iter().map(|e| e.id).collect();
            ctx.intentar(&format!("escolta:{k}"), O::AsignarEscolta(pb::OrdenAsignarEscolta { caravana_id: k.clone(), heroe_id: yo, escuadron_ids }), REINTENTO_MS).await?;
        }
        ("unirse", Objetivo::EjercitoId(e)) => {
            if columna(ctx.puerto.observar(), &yo).is_none_or(|c| c.id != e) {
                ctx.intentar(&format!("unirse:{e}"), O::UnirseEnCampo(pb::OrdenUnirseEnCampo { ejercito_id: e.clone(), heroe_id: yo }), REINTENTO_MS).await?;
            }
        }
        ("atacar", o) => {
            let tipo = match o {
                Objetivo::CampamentoId(x) => orden_atacar::objetivo::Tipo::CampamentoId(x),
                Objetivo::EjercitoId(x) => orden_atacar::objetivo::Tipo::EjercitoId(x),
                Objetivo::CaravanaId(x) => orden_atacar::objetivo::Tipo::CaravanaId(x),
                Objetivo::AsentamientoId(x) => orden_atacar::objetivo::Tipo::AsentamientoId(x),
                Objetivo::PuebloId(x) => orden_atacar::objetivo::Tipo::PuebloId(x),
                Objetivo::AvanzadaId(x) => orden_atacar::objetivo::Tipo::AvanzadaId(x),
                _ => return Ok(()),
            };
            // Nunca declara la guerra: la orden solo vale con la guerra ya declarada.
            let o = O::Atacar(pb::OrdenAtacar { heroe_id: yo, objetivo: Some(pb::orden_atacar::Objetivo { tipo: Some(tipo) }), declara_guerra: None });
            ctx.intentar("atacar", o, REINTENTO_MS).await?;
        }
        _ => {}
    }
    Ok(())
}
