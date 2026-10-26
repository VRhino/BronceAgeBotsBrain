//! Los cerebros con plaza (`12_NPC_Fuera_Del_Motor.md` §16 del motor; TypeScript `typescript-final`, `src/bots/cerebro/gobierno.ts` y `militar.ts`): lo que hace cada residente en
//! casa y lo que su cargo le pide. Primera parte:
//!
//! - **Volver a casa**: quien reside en la plaza y anda fuera (recién mudado, de vuelta) marcha a ella y entra.
//! - **Rey**: toda plaza de su Facción tiene Gobernador (el residente de id más bajo) y adopta las tecnologías que le aparecen.
//! - **Gobernador**: Tesorero, las granjas mínimas, el mercado, los edificios militares, la taberna y el palacio, el primer recinto y la subida de nivel. El servidor dice si se puede
//!   (coste, gates, sitio): un rechazo espera y se reintenta.
//! - **Tesorero**: las caravanas comerciales que le caben, los trueques que le proponen (acepta si le sobra lo que entrega), el trueque de supervivencia a tiempo y el mercado
//!   (vende lo que sobra, compra lo que escasea).
//! - **Residente**: recluta la mejor tropa que la plaza sepa hacer y guarnece con sus escuadras más fuertes hasta el cupo, sin meter nunca la última que le queda fuera.
//! - **Sin cargo**: sale a cazar el campamento de bandidos de su plaza si puede con él, o se muda a la plaza de su Facción con 2 residentes menos.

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
        if en_salida(ctx, d).await? {
            return Ok(());
        }
        return volver_a_casa(ctx, d, casa).await;
    }
    let Some(plaza) = plaza(ctx, casa) else { return Ok(()) };
    let cargos = plaza.cargos.clone().unwrap_or_default();
    if cargos.gobernador_id.as_deref() == Some(ctx.yo) {
        gobernador(ctx, d, &plaza, &cargos).await?;
    }
    if cargos.tesorero_id.as_deref() == Some(ctx.yo) {
        tesorero(ctx, &plaza).await?;
    }
    reclutar(ctx, d, &plaza).await?;
    guarnecer(ctx, &plaza).await?;
    salir(ctx, d, &plaza, &cargos).await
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

async fn gobernador<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, d: &Datos, plaza: &pb::Asentamiento, cargos: &pb::Cargos) -> Result<(), Fallo> {
    let id = plaza.id.clone();
    if cargos.tesorero_id.is_none() {
        let o = O::AsignarCargoLocal(pb::OrdenAsignarCargoLocal { asentamiento_id: id.clone(), cargo: "tesorero".into(), heroe_id: ctx.yo.into() });
        ctx.intentar(&format!("tesorero:{id}"), o, ESPERA_OBRA_MS).await?;
    }
    let nivel = plaza.nivel_actual;
    // La comida antes que nada: sin las granjas mínimas no se construye otra cosa este turno. Después, lo que pide la subida siguiente (los que faltan de su lista, o los
    // distintos que falten hasta su mínimo), el mercado y los edificios militares, la taberna y el palacio; solo lo que el nivel de la plaza ya deja construir.
    let quiere: Vec<String> = if tiene(plaza, "granja") < GRANJAS_MINIMAS {
        vec!["granja".into()]
    } else {
        let mut q: Vec<String> = Vec::new();
        if let Some(r) = d.requisitos.get(&(nivel + 1)) {
            let faltan: Vec<&String> = r.edificios.iter().filter(|t| tiene(plaza, t) == 0).collect();
            let hechos = r.edificios.len() - faltan.len();
            let cuantos = r.minimo.map_or(faltan.len(), |m| m.saturating_sub(hechos));
            q.extend(faltan.into_iter().take(cuantos).cloned());
        }
        q.extend(["mercado", "barracon", "galeriaDeTiro", "taberna", "palacio"].into_iter().filter(|t| tiene(plaza, t) == 0).map(String::from));
        q.retain(|t| d.nivel_para_construir.get(t).copied().unwrap_or(1) <= nivel);
        q
    };
    for tipo in quiere {
        let o = O::AnadirEdificioManualmente(pb::OrdenAnadirEdificioManualmente { asentamiento_id: id.clone(), cargo: "gobernador".into(), tipo: tipo.clone() });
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
    // Reclutar gasta la población que pide el ascenso (M9): con una escuadra propia ya, no recluta mientras la plaza no tenga los pesants de la subida siguiente.
    let pesants = plaza.poblacion.as_ref().and_then(|p| p.pesants.as_ref()).map_or(0, |r| r.valor_en_t0);
    let ya_tiene = entidades(ctx.puerto.observar()).any(|c| matches!(c, Cuerpo::Escuadron(e) if e.heroe_id == ctx.yo && e.prestada_por_campamento_id.is_none() && e.cantidad > 0));
    if ya_tiene && d.requisitos.get(&(plaza.nivel_actual + 1)).is_some_and(|r| pesants < r.pesants) {
        return Ok(());
    }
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

// ───────────────────────────── Salir de casa ─────────────────────────────

/// Lo que hace fuera quien salió de su plaza; si se pierde (reinicio), vuelve a casa.
pub(crate) enum Salida {
    /// Va a por el campamento de bandidos de su plaza.
    Cazar { bandidos: String },
}

/// Sus escuadras propias fuera de la guarnición y con gente.
fn libres<C: Tipos + ?Sized>(ctx: &Contexto<'_, C>) -> Vec<pb::Escuadron> {
    entidades(ctx.puerto.observar())
        .filter_map(|c| match c {
            Cuerpo::Escuadron(e) if e.heroe_id == ctx.yo && e.cantidad > 0 && !e.en_guarnicion && e.prestada_por_campamento_id.is_none() => Some(e.clone()),
            _ => None,
        })
        .collect()
}

/// El que está en casa sin cargo decide si sale: a cazar el campamento de bandidos de su plaza (§16) o a vivir a la plaza de su Facción que menos residentes tiene.
async fn salir<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, d: &Datos, plaza: &pb::Asentamiento, cargos: &pb::Cargos) -> Result<(), Fallo> {
    let yo = ctx.yo.to_string();
    let con_cargo = [&cargos.gobernador_id, &cargos.tesorero_id, &cargos.general_id, &cargos.maestro_obras_id, &cargos.sacerdote_id].iter().any(|c| c.as_deref() == Some(yo.as_str()));
    if con_cargo {
        return Ok(());
    }
    let a = ctx.puerto.observar();
    // Caza el campamento de bandidos de su plaza, si lo ve, nadie va ya y puede con él.
    let bandidos = entidades(a).find_map(|c| match c {
        Cuerpo::CampamentoBandidos(b) if b.asentamiento_id.as_deref() == Some(plaza.id.as_str()) => Some(b.clone()),
        _ => None,
    });
    if let Some(b) = bandidos {
        let clave = format!("bandido:{}", b.id);
        let libre = ctx.con_pizarra(|p| p.encargos.get(&clave).is_none_or(|h| *h == yo));
        let escuadras = libres(ctx);
        let poder: u32 = escuadras.iter().map(|e| d.poder_de(e)).sum();
        if libre && poder > b.poder {
            let objetivo = Some(pb::orden_movilizar_ejercito::Objetivo { tipo: b.posicion.clone().map(pb::orden_movilizar_ejercito::objetivo::Tipo::Punto) });
            let o = O::MovilizarEjercito(pb::OrdenMovilizarEjercito {
                asentamiento_id: plaza.id.clone(),
                heroe_id: yo.clone(),
                escuadron_ids: escuadras.into_iter().map(|e| e.id).collect(),
                objetivo,
                politica_de_union: None,
                carga: None,
            });
            if ctx.intentar(&format!("cazar:{}", b.id), o, ESPERA_TRAS_RECHAZO_MS).await?.is_some_and(|r| r.resultado == pb::Resultado::OrdenAceptada as i32) {
                ctx.con_pizarra(|p| p.encargos.insert(clave, yo));
                ctx.memoria.salida = Some(Salida::Cazar { bandidos: b.id });
            }
            return Ok(());
        }
    }
    repartirse(ctx, plaza).await
}

/// Reparto de la defensa (§16): si su plaza tiene 2 residentes o más que la de su Facción que menos tiene, se muda a ella.
async fn repartirse<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, plaza: &pb::Asentamiento) -> Result<(), Fallo> {
    let menos = entidades(ctx.puerto.observar())
        .filter_map(|c| match c {
            Cuerpo::Asentamiento(p) if p.faccion_id == plaza.faccion_id => Some((p.casas_compradas.len(), p.id.clone())),
            _ => None,
        })
        .min();
    let Some((_, destino)) = menos.filter(|(n, id)| *id != plaza.id && plaza.casas_compradas.len() >= n + 2) else { return Ok(()) };
    let yo = ctx.yo.to_string();
    let salida = O::SalirAlMundo(pb::OrdenSalirAlMundo { asentamiento_id: plaza.id.clone(), heroe_id: yo.clone(), escuadron_ids: vec![], carga: None });
    if !ctx.intentar(&format!("mudarse:{destino}"), salida, ESPERA_TRAS_RECHAZO_MS).await?.is_some_and(|r| r.resultado == pb::Resultado::OrdenAceptada as i32) {
        return Ok(());
    }
    // Ya vive allí: `volver_a_casa` le lleva y le hace entrar.
    ctx.puerto.actuar(O::CambiarResidencia(pb::OrdenCambiarResidencia { destino_id: destino, heroe_id: yo })).await?;
    Ok(())
}

/// Fuera, con un plan: de camino, sigue; parado junto a los bandidos, ataca. Después, a casa.
async fn en_salida<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, d: &Datos) -> Result<bool, Fallo> {
    let Some(Salida::Cazar { bandidos }) = ctx.memoria.salida.take() else { return Ok(false) };
    let Some(col) = columna(ctx.puerto.observar(), ctx.yo) else { return Ok(false) };
    let parada = col.estado == EstadoColumna::ColumnaEstacionada as i32;
    let sitio = entidades(ctx.puerto.observar()).find_map(|c| match c {
        Cuerpo::CampamentoBandidos(b) if b.id == bandidos => b.posicion.clone(),
        _ => None,
    });
    let yo = ctx.yo.to_string();
    match sitio {
        Some(_) if !parada => {
            ctx.memoria.salida = Some(Salida::Cazar { bandidos });
            return Ok(true);
        }
        Some(s) if distancia(&s, &posicion(&col, ctx.ahora_ms)) <= d.radio_encuentro => {
            let objetivo = Some(pb::orden_atacar::Objetivo { tipo: Some(pb::orden_atacar::objetivo::Tipo::CampamentoId(bandidos.clone())) });
            ctx.puerto.actuar(O::Atacar(pb::OrdenAtacar { heroe_id: yo.clone(), objetivo, declara_guerra: None })).await?;
        }
        _ => {}
    }
    ctx.con_pizarra(|p| {
        if p.encargos.get(&format!("bandido:{bandidos}")) == Some(&yo) {
            p.encargos.remove(&format!("bandido:{bandidos}"));
        }
    });
    Ok(false)
}

// ───────────────────────────── Tesorero ─────────────────────────────

/// Por debajo de esta fracción de su capacidad, de un recurso no sobra (ni para pagar ni para vender); por encima de la primera se vende, por debajo de la segunda se compra.
const COLCHON: f64 = 0.3;
const EXCEDENTE: f64 = 0.7;
const ESCASEZ: f64 = 0.2;
const FRACCION_A_VENDER: f64 = 0.25;
/// El trueque de supervivencia salta cuando lo que queda de un recurso que baja no cubre estas horas (§16).
const HORAS_DE_RESERVA: i64 = 4;
/// Lo que pasa entre una orden de mercado y la siguiente del mismo recurso.
const ESPERA_TRAS_MERCADO_MS: i64 = 6 * 3_600_000;

/// Cuánto hay de un recurso ahora: su ritmo evaluado en `t`, entre su mínimo y su capacidad.
fn cantidad(e: &pb::Existencia, t: i64) -> i64 {
    let Some(r) = e.cantidad.as_ref() else { return 0 };
    let mut v = if r.en_escalones { r.valor_en_t0 } else { r.valor_en_t0 + r.por_minuto * (t - r.t0_ms).max(0) / 60_000 };
    if let Some(max) = r.maximo {
        v = v.min(max);
    }
    v.clamp(r.minimo.unwrap_or(0), e.capacidad.max(0))
}

fn fraccion(e: &pb::Existencia, t: i64) -> f64 {
    if e.capacidad <= 0 {
        0.0
    } else {
        cantidad(e, t) as f64 / e.capacidad as f64
    }
}

async fn tesorero<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, plaza: &pb::Asentamiento) -> Result<(), Fallo> {
    let mercado = plaza.edificios.iter().any(|e| e.tipo == "mercado" && e.estado == EstadoEdificio::EdificioActivo as i32);
    if !mercado {
        return Ok(());
    }
    caravanas_comerciales(ctx, plaza).await?;
    contestar_trueques(ctx, plaza).await?;
    mercado_y_supervivencia(ctx, plaza).await
}

/// Todas las caravanas comerciales que le quepan (carro básico con buey), completando antes las que quedaron a medias. El cupo lo dice el servidor al rechazar la siguiente.
async fn caravanas_comerciales<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, plaza: &pb::Asentamiento) -> Result<(), Fallo> {
    let propias: Vec<pb::Caravana> = entidades(ctx.puerto.observar())
        .filter_map(|c| match c {
            Cuerpo::Caravana(x) if x.tipo == pb::TipoCaravana::CaravanaComercial as i32 && x.origen_asentamiento_id == plaza.id => Some(x.clone()),
            _ => None,
        })
        .collect();
    let mut a_medias = false;
    for c in &propias {
        match c.carros.first() {
            None => {
                a_medias = true;
                ctx.intentar(&format!("carro:{}", c.id), O::AgregarCarroCaravana(pb::OrdenAgregarCarroCaravana { caravana_id: c.id.clone(), tipo_carro: "basico".into() }), ESPERA_OBRA_MS).await?;
            }
            Some(carro) if carro.animal.is_none() => {
                a_medias = true;
                let o = O::ComprarAnimalCaravana(pb::OrdenComprarAnimalCaravana { caravana_id: c.id.clone(), carro_indice: 0, tipo_animal: "buey".into() });
                ctx.intentar(&format!("animal:{}", c.id), o, ESPERA_OBRA_MS).await?;
            }
            _ => {}
        }
    }
    if !a_medias {
        ctx.intentar(&format!("caravana:{}", plaza.id), O::CrearCaravana(pb::OrdenCrearCaravana { asentamiento_id: plaza.id.clone() }), ESPERA_TRAS_RECHAZO_MS).await?;
    }
    Ok(())
}

/// Acepta los trueques que le proponen si le sobra lo que tendría que entregar; si no, los rechaza.
async fn contestar_trueques<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, plaza: &pb::Asentamiento) -> Result<(), Fallo> {
    let t = ctx.ahora_ms;
    let propuestos: Vec<(String, bool)> = entidades(ctx.puerto.observar())
        .filter_map(|c| match c {
            Cuerpo::AcuerdoTrueque(x) if x.estado == pb::EstadoTrueque::TruequePropuesto as i32 && x.asentamiento_b_id == plaza.id => {
                let sobra = x.lineas_b.iter().all(|l| plaza.almacen.get(&l.recurso).is_some_and(|e| fraccion(e, t) > COLCHON && cantidad(e, t) >= l.cantidad_total));
                Some((x.id.clone(), sobra))
            }
            _ => None,
        })
        .collect();
    for (id, sobra) in propuestos {
        let o = if sobra { O::AceptarTrueque(pb::OrdenAceptarTrueque { acuerdo_id: id.clone() }) } else { O::RechazarTrueque(pb::OrdenRechazarTrueque { acuerdo_id: id.clone() }) };
        ctx.intentar(&format!("trueque:{id}"), o, ESPERA_OBRA_MS).await?;
    }
    Ok(())
}

/// En su mercado: el trueque de supervivencia (lo que baja y no cubre [`HORAS_DE_RESERVA`] se compra a tiempo), y luego vende lo que le sobra y compra lo que le escasea, sin
/// duplicar órdenes. ponytail: compra en su propio mercado; el trueque con una plaza que lo vende (TypeScript, la pizarra de mostradores) llega con el explorador de plazas.
async fn mercado_y_supervivencia<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, plaza: &pb::Asentamiento) -> Result<(), Fallo> {
    let t = ctx.ahora_ms;
    let activas: Vec<String> = entidades(ctx.puerto.observar())
        .filter_map(|c| match c {
            Cuerpo::OrdenMercado(o) if o.asentamiento_id == plaza.id && o.estado == pb::EstadoOrden::OrdenActiva as i32 => Some(o.recurso.clone()),
            _ => None,
        })
        .collect();
    let mut recursos: Vec<(&String, &pb::Existencia)> = plaza.almacen.iter().collect();
    recursos.sort_by_key(|(r, _)| (*r).clone());
    for (recurso, e) in recursos {
        if e.capacidad <= 0 || activas.contains(recurso) {
            continue;
        }
        let ahora = cantidad(e, t);
        // La tendencia: en escalones, la del minuto siguiente; si no, la del ritmo.
        let baja = e.cantidad.as_ref().map_or(0, |r| -r.por_minuto);
        let reserva = baja * 60 * HORAS_DE_RESERVA;
        let (es_compra, n) = if baja > 0 && ahora < reserva {
            (true, (reserva - ahora).min(e.capacidad - ahora))
        } else if fraccion(e, t) >= EXCEDENTE {
            (false, ((ahora as f64 - e.capacidad as f64 * EXCEDENTE) * FRACCION_A_VENDER) as i64)
        } else if fraccion(e, t) <= ESCASEZ {
            (true, (e.capacidad as f64 * ESCASEZ) as i64 - ahora)
        } else {
            continue;
        };
        // Lo pactado va en unidades enteras.
        let n = n / 1000 * 1000;
        if n <= 0 {
            continue;
        }
        let tipo = if es_compra { "compra" } else { "venta" };
        let o = O::ColocarOrdenMercado(pb::OrdenColocarOrdenMercado { asentamiento_id: plaza.id.clone(), tipo: tipo.into(), recurso: recurso.clone(), cantidad: n, precio: None });
        let clave = format!("{tipo}:{}:{recurso}", plaza.id);
        // Una orden que caducó sin nadie al otro lado no se repone enseguida: el mercado no tenía con quién.
        if ctx.intentar(&clave, o, ESPERA_TRAS_RECHAZO_MS).await?.is_some_and(|r| r.resultado == pb::Resultado::OrdenAceptada as i32) {
            ctx.esperar(&clave, ESPERA_TRAS_MERCADO_MS);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_cantidad_sigue_su_ritmo_entre_minimo_y_capacidad() {
        let ritmo = |v, por_minuto| pb::Existencia { cantidad: Some(pb::Ritmo { valor_en_t0: v, t0_ms: 0, por_minuto, ..Default::default() }), capacidad: 100_000 };
        assert_eq!(cantidad(&ritmo(50_000, -1_000), 10 * 60_000), 40_000);
        assert_eq!(cantidad(&ritmo(50_000, -1_000), 90 * 60_000), 0, "no baja de cero");
        assert_eq!(cantidad(&ritmo(90_000, 1_000), 60 * 60_000), 100_000, "ni pasa de la capacidad");
        assert_eq!(fraccion(&ritmo(25_000, 0), 0), 0.25);
    }
}
