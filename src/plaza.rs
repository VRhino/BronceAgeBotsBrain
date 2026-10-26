//! Los cerebros con plaza (`12_NPC_Fuera_Del_Motor.md` §16 del motor; TypeScript `typescript-final`, `src/bots/cerebro/gobierno.ts` y `militar.ts`): lo que hace cada residente en
//! casa y lo que su cargo le pide. Primera parte:
//!
//! - **Volver a casa**: quien reside en la plaza y anda fuera (recién mudado, de vuelta) marcha a ella y entra.
//! - **Rey**: toda plaza de su Facción tiene Gobernador (el residente de id más bajo) y adopta las tecnologías que le aparecen.
//! - **Gobernador**: Tesorero, las granjas mínimas, el mercado, los edificios militares, la taberna y el palacio, el primer recinto y la subida de nivel. El servidor dice si se puede
//!   (coste, gates, sitio): un rechazo espera y se reintenta.
//! - **Residente**: recluta la mejor tropa que la plaza sepa hacer y guarnece con sus escuadras más fuertes hasta el cupo, sin dejar nunca fuera ninguna.

use contrato::v1::{self as pb, entidad::Cuerpo, orden::Cuerpo as O, orden_marchar_a, ubicacion_heroe::Donde, EstadoColumna, EstadoEdificio};

use crate::{
    cerebro::{columna, distancia, entidades, posicion, Tipos},
    datos::Datos,
    runner::{Contexto, ESPERA_TRAS_RECHAZO_MS},
    Fallo,
};

/// Las granjas que tiene que haber antes de construir nada más (la comida primero).
const GRANJAS_MINIMAS: usize = 2;
/// Lo que espera un edificio, un cargo o una subida tras un rechazo.
const ESPERA_OBRA_MS: i64 = 10 * 60_000;

pub(crate) async fn con_plaza<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, d: &Datos, h: pb::Heroe, casa: &str) -> Result<(), Fallo> {
    rey(ctx).await?;
    let dentro = matches!(h.ubicacion.as_ref().and_then(|u| u.donde.as_ref()), Some(Donde::AsentamientoId(a)) if a == casa);
    if !dentro {
        return volver_a_casa(ctx, d, casa).await;
    }
    let Some(plaza) = plaza(ctx, casa) else { return Ok(()) };
    let cargos = plaza.cargos.clone().unwrap_or_default();
    if cargos.gobernador_id.as_deref() == Some(ctx.yo) {
        gobernador(ctx, &plaza, &cargos).await?;
    }
    reclutar(ctx, d, &plaza).await?;
    guarnecer(ctx, &plaza).await
}

/// La plaza `id` con su interior (la de `ASENTAMIENTO`) o, si no, la que vea.
fn plaza<C: Tipos + ?Sized>(ctx: &Contexto<'_, C>, id: &str) -> Option<pb::Asentamiento> {
    let a = ctx.puerto.observar();
    let interior = a.ambitos.get(&format!("ASENTAMIENTO:{id}")).into_iter().flat_map(|x| x.entidades.values());
    interior.chain(entidades(a)).find_map(|c| match c {
        Cuerpo::Asentamiento(p) if p.id == id => Some(p.clone()),
        _ => None,
    })
}

/// Fuera de casa: marcha a ella y, en la puerta, entra.
async fn volver_a_casa<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, d: &Datos, casa: &str) -> Result<(), Fallo> {
    let (Some(col), Some(p)) = (columna(ctx.puerto.observar(), ctx.yo), plaza(ctx, casa).and_then(|p| p.posicion)) else { return Ok(()) };
    if col.estado != EstadoColumna::ColumnaEstacionada as i32 || col.lider_id != ctx.yo {
        return Ok(());
    }
    let yo = ctx.yo.to_string();
    if distancia(&posicion(&col, ctx.ahora_ms), &p) <= d.radio_puerta {
        // Solo se entra con `entrar`; un ejército entra con `guarnecer`.
        let o = if col.tipo == pb::TipoColumna::ColumnaEjercito as i32 {
            O::Guarnecer(pb::OrdenGuarnecer { asentamiento_id: casa.into(), heroe_id: yo })
        } else {
            O::EntrarEnAsentamiento(pb::OrdenEntrarEnAsentamiento { asentamiento_id: casa.into(), heroe_id: yo })
        };
        ctx.intentar(&format!("entrar:{casa}"), o, 5 * 60_000).await?;
    } else {
        let objetivo = Some(orden_marchar_a::Objetivo { tipo: Some(orden_marchar_a::objetivo::Tipo::AsentamientoId(casa.into())) });
        ctx.intentar(&format!("ir:{casa}"), O::MarcharA(pb::OrdenMarcharA { heroe_id: yo, objetivo }), 5 * 60_000).await?;
    }
    Ok(())
}

// ───────────────────────────── Rey ─────────────────────────────

/// Un Gobernador para cada plaza de su Facción que no lo tenga, y las tecnologías que le aparecen.
async fn rey<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>) -> Result<(), Fallo> {
    let Some(f) = ctx.faccion() else { return Ok(()) };
    let a = ctx.puerto.observar();
    let es_rey = entidades(a).any(|c| matches!(c, Cuerpo::Faccion(x) if x.id == f && x.rey_id.as_deref() == Some(ctx.yo)));
    if !es_rey {
        return Ok(());
    }
    let sin_gobernador: Vec<(String, String)> = entidades(a)
        .filter_map(|c| match c {
            Cuerpo::Asentamiento(p) if p.faccion_id == f && p.cargos.as_ref().is_none_or(|x| x.gobernador_id.is_none()) => {
                p.casas_compradas.iter().min().map(|h| (p.id.clone(), h.clone()))
            }
            _ => None,
        })
        .collect();
    let por_adoptar: Vec<String> = entidades(a)
        .filter_map(|c| match c {
            Cuerpo::Tecnologias(t) if t.faccion_id == f => Some(t.aparecidas.iter().filter(|x| !t.adoptadas.contains(x)).cloned().collect::<Vec<_>>()),
            _ => None,
        })
        .next()
        .unwrap_or_default();
    for (plaza, heroe) in sin_gobernador {
        let o = O::AsignarCargoLocal(pb::OrdenAsignarCargoLocal { asentamiento_id: plaza.clone(), cargo: "gobernador".into(), heroe_id: heroe });
        ctx.intentar(&format!("gobernador:{plaza}"), o, ESPERA_OBRA_MS).await?;
    }
    // ponytail: adopta en cuanto el servidor le deja pagar; guardar el doble de la tarifa como margen (TypeScript) cuando la tecnología tenga su tanda.
    for t in por_adoptar {
        let o = O::AdoptarTecnologia(pb::OrdenAdoptarTecnologia { faccion_id: f.clone(), tecnologia_id: t.clone() });
        ctx.intentar(&format!("tecnologia:{t}"), o, ESPERA_TRAS_RECHAZO_MS).await?;
    }
    Ok(())
}

// ───────────────────────────── Gobernador ─────────────────────────────

fn tiene(plaza: &pb::Asentamiento, tipo: &str) -> usize {
    plaza.edificios.iter().filter(|e| e.tipo == tipo).count()
}

async fn gobernador<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, plaza: &pb::Asentamiento, cargos: &pb::Cargos) -> Result<(), Fallo> {
    let id = plaza.id.clone();
    if cargos.tesorero_id.is_none() {
        let o = O::AsignarCargoLocal(pb::OrdenAsignarCargoLocal { asentamiento_id: id.clone(), cargo: "tesorero".into(), heroe_id: ctx.yo.into() });
        ctx.intentar(&format!("tesorero:{id}"), o, ESPERA_OBRA_MS).await?;
    }
    let nivel = plaza.nivel_actual;
    let mercado_activo = plaza.edificios.iter().any(|e| e.tipo == "mercado" && e.estado == EstadoEdificio::EdificioActivo as i32);
    // La comida antes que nada: sin las granjas mínimas no se construye otra cosa este turno.
    let quiere: Vec<&str> = if tiene(plaza, "granja") < GRANJAS_MINIMAS {
        vec!["granja"]
    } else {
        [("mercado", true), ("barracon", true), ("galeriaDeTiro", true), ("taberna", nivel >= 2 && mercado_activo), ("palacio", nivel >= 2)]
            .into_iter()
            .filter(|&(t, cuando)| cuando && tiene(plaza, t) == 0)
            .map(|(t, _)| t)
            .collect()
    };
    for tipo in quiere {
        let o = O::AnadirEdificioManualmente(pb::OrdenAnadirEdificioManualmente { asentamiento_id: id.clone(), cargo: "gobernador".into(), tipo: tipo.into() });
        ctx.intentar(&format!("edificio:{id}:{tipo}"), o, ESPERA_OBRA_MS).await?;
    }
    if plaza.recintos.is_empty() {
        let o = O::ComprometerRecinto(pb::OrdenComprometerRecinto { asentamiento_id: id.clone(), cargo: "gobernador".into(), nivel: "1".into() });
        ctx.intentar(&format!("recinto:{id}"), o, ESPERA_TRAS_RECHAZO_MS).await?;
    }
    // Subir de nivel en cuanto cumple: el servidor decide los gates, el coste y la solvencia.
    if plaza.ascenso.is_none() {
        ctx.intentar(&format!("ascenso:{id}"), O::SolicitarAscenso(pb::OrdenSolicitarAscenso { asentamiento_id: id }), ESPERA_TRAS_RECHAZO_MS).await?;
    }
    Ok(())
}

// ───────────────────────────── Residente ─────────────────────────────

/// Recluta (o repone) una escuadra de la mejor tropa que su plaza sepa hacer: la de escalón más alto con su edificio activo y su tecnología adoptada.
async fn reclutar<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, d: &Datos, plaza: &pb::Asentamiento) -> Result<(), Fallo> {
    let f = ctx.faccion().unwrap_or_default();
    let adoptadas: Vec<String> = entidades(ctx.puerto.observar())
        .find_map(|c| match c {
            Cuerpo::Tecnologias(t) if t.faccion_id == f => Some(t.adoptadas.clone()),
            _ => None,
        })
        .unwrap_or_default();
    let activo = |e: &str| e == "centroUrbano" || plaza.edificios.iter().any(|x| x.tipo == e && x.estado == EstadoEdificio::EdificioActivo as i32);
    let mut tropas: Vec<_> = d.tropas.iter().filter(|t| activo(&t.edificio) && t.tecnologia.as_ref().is_none_or(|x| adoptadas.contains(x))).collect();
    tropas.sort_by_key(|t| (std::cmp::Reverse(t.escalon), t.id.clone()));
    let Some(t) = tropas.first() else { return Ok(()) };
    let o = O::ReclutarTropa(pb::OrdenReclutarTropa { asentamiento_id: plaza.id.clone(), heroe_id: ctx.yo.into(), tropa_id: t.id.clone(), origen: None });
    ctx.intentar(&format!("reclutar:{}", t.id), o, ESPERA_TRAS_RECHAZO_MS).await?;
    Ok(())
}

/// Guarnece con sus escuadras más fuertes hasta llenar el cupo, pero nunca la última que le queda fuera.
async fn guarnecer<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, plaza: &pb::Asentamiento) -> Result<(), Fallo> {
    let a = ctx.puerto.observar();
    let mias: Vec<pb::Escuadron> = entidades(a)
        .filter_map(|c| match c {
            Cuerpo::Escuadron(e) if e.heroe_id == ctx.yo && e.cantidad > 0 && e.prestada_por_campamento_id.is_none() => Some(e.clone()),
            _ => None,
        })
        .collect();
    let dentro: u32 = entidades(a)
        .filter_map(|c| match c {
            Cuerpo::Escuadron(e) if plaza.guarnicion_ids.contains(&e.id) => Some(e.cantidad),
            _ => None,
        })
        .sum();
    let mut libres: Vec<&pb::Escuadron> = mias.iter().filter(|e| !e.en_guarnicion).collect();
    libres.sort_by_key(|e| (std::cmp::Reverse(e.cantidad * (e.nivel + 1)), e.id.clone()));
    let mut cabe = plaza.cupo_guarnicion.saturating_sub(dentro);
    let mut quedan = libres.len();
    for e in libres {
        if quedan <= 1 || e.cantidad > cabe {
            continue;
        }
        let r = ctx.intentar(&format!("guarnicion:{}", e.id), O::AsignarGuarnicion(pb::OrdenAsignarGuarnicion { squad_id: e.id.clone() }), ESPERA_TRAS_RECHAZO_MS).await?;
        if r.is_some_and(|r| r.resultado == pb::Resultado::OrdenAceptada as i32) {
            cabe -= e.cantidad;
            quedan -= 1;
        }
    }
    Ok(())
}
