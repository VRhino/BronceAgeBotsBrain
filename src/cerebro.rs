//! El cerebro de un bot (`Docs/Arquitectura/12_NPC_Fuera_Del_Motor.md` §3, §12 y §16 del motor), sobre lo que le llega por el contrato. Hoy, el bot **sin plaza**: se busca una
//! Facción (la crea o pide entrar, según su perfil, D57; el Rey acepta toda solicitud), pide la leva prestada, sale a buscar los bandidos del anillo de su campamento y los caza
//! con lo que puede vencer, abre los alijos que pisa, vuelve, vacía el carro y, si su Facción ya tiene una plaza, se muda a ella.
//!
//! El orden de las órdenes sigue a los bots del batch de Rust (`crates/batch/src/simmil/pol.rs`) y las decisiones al cerebro TypeScript (`typescript-final`,
//! `src/bots/cerebro/sinPlaza.ts`). Las cifras de reglas que el contrato no manda van aquí como placeholders marcados (`ponytail:`).

use std::collections::BTreeMap;

use contrato::almacen::Almacen;
use contrato::v1::{
    self as pb, contenedor_escuadron::Donde as Contenedor, entidad::Cuerpo, orden::Cuerpo as O, orden_atacar, orden_marchar_a, ubicacion_heroe::Donde, EstadoColumna, Punto, Resultado,
};

use crate::{
    llegadas::Perfil,
    runner::{Cerebro, Contexto, ESPERA_TRAS_RECHAZO_MS},
    Fallo,
};

/// La leva que pide prestada: la milicia de lanceros (con las tres tropas comería el triple).
const PRESTAMO: &str = "milicia_lanceros";
/// ponytail: poder de un lancero de leva (TypeScript: 25 de poder 2 = 50 por escuadra); sacarlo del catálogo de tropas cuando el contrato lo publique.
const PODER_POR_LANCERO: u32 = 2;
/// ponytail: el anillo de bandidos de un campamento (`crates/batch/src/sim.rs`, `ANILLO_CAMPAMENTO`), en milésimas.
const ANILLO: (i64, i64) = (30_000, 120_000);
/// ponytail: a qué distancia de un sitio se está en él (la puerta, un alijo), en milésimas.
const RADIO_PUERTA: i64 = 3_000;
/// Lo que mira alrededor al pensar: el anillo entero.
const MIRA: i64 = ANILLO.1 + 20_000;
/// Puntos de la vuelta al anillo del explorador.
const VUELTA: u32 = 8;
/// Lo que vale un bandido apuntado en la pizarra, y lo que espera respuesta a una solicitud de ingreso antes de fundar la suya.
const VIGENCIA_BANDIDO_MS: i64 = 3 * 3_600_000;
const ESPERA_SOLICITUD_MS: i64 = 2 * 3_600_000;

/// Lo que un bot recuerda de sí: desechable, se rehace mirando el mundo.
#[derive(Default)]
pub struct Memoria {
    plan: Option<Plan>,
    solicitud: Option<(String, i64)>,
}

enum Plan {
    /// Recorre el anillo de su campamento sin tropa: empezó en el paso `inicio` de la vuelta y va por `paso`.
    Explorar { inicio: u32, paso: u32 },
    /// Va a por un campamento de bandidos.
    Cazar { bandidos: String },
    /// Vuelve a su campamento.
    Volver,
    /// Va a vivir a la plaza de su Facción.
    Mudarse,
}

/// Lo que se cuentan los bots de una Facción: los bandidos que vieron (los campamentos de bandidos no tienen memoria en la vista) y quién explora qué anillo.
#[derive(Default)]
pub struct Pizarra {
    bandidos: BTreeMap<String, (Punto, u32, i64)>,
    explorador: BTreeMap<String, String>,
    /// Cuándo acabó el último explorador su vuelta al anillo de cada campamento.
    explorado: BTreeMap<String, i64>,
    /// La Facción de cada Rey que la apuntó: los amigos buscan la de su líder; los tardíos, una cualquiera. ponytail: hace de la lista pública de Facciones, que el contrato no manda.
    facciones: BTreeMap<String, String>,
}

/// El cerebro de los bots.
#[derive(Default)]
pub struct Bot;

impl Cerebro for Bot {
    type Memoria = Memoria;
    type Pizarra = Pizarra;

    async fn pensar(&self, ctx: &mut Contexto<'_, Self>) -> Result<(), Fallo> {
        pensar(ctx).await
    }
}

/// Los cerebros que piensan con la memoria y la pizarra de [`Bot`] (el propio [`Bot`], o uno que lo envuelve para mirarlo).
pub trait Tipos: Cerebro<Memoria = Memoria, Pizarra = Pizarra> {}
impl<C: Cerebro<Memoria = Memoria, Pizarra = Pizarra>> Tipos for C {}

/// Lo que piensa un bot.
pub async fn pensar<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>) -> Result<(), Fallo> {
    let Some(h) = heroe(ctx.puerto.observar(), ctx.yo) else { return Ok(()) };
    if h.residencia_id.as_deref().is_some_and(|r| r.starts_with("as-")) {
        return Ok(()); // con plaza: los cerebros de la plaza (siguiente paso de 7E)
    }
    rey(ctx).await?;
    mirar(ctx, &h).await?;
    sin_plaza(ctx, h).await
}

// ───────────────────────────── Lecturas ─────────────────────────────

fn entidades(a: &Almacen) -> impl Iterator<Item = &Cuerpo> {
    a.ambitos.values().flat_map(|x| x.entidades.values())
}

fn heroe(a: &Almacen, yo: &str) -> Option<pb::Heroe> {
    entidades(a).find_map(|c| match c {
        Cuerpo::Heroe(h) if h.id == yo => Some(h.clone()),
        _ => None,
    })
}

fn faccion(a: &Almacen, id: &str) -> Option<pb::Faccion> {
    entidades(a).find_map(|c| match c {
        Cuerpo::Faccion(f) if f.id == id => Some(f.clone()),
        _ => None,
    })
}

fn campamento(a: &Almacen, id: &str) -> Option<pb::CampamentoMercenarios> {
    entidades(a).find_map(|c| match c {
        Cuerpo::CampamentoMercenarios(k) if k.id == id => Some(k.clone()),
        _ => None,
    })
}

/// Su columna, si va en una.
fn columna(a: &Almacen, yo: &str) -> Option<pb::Ejercito> {
    entidades(a).find_map(|c| match c {
        Cuerpo::Ejercito(e) if e.participantes.iter().any(|p| p.heroe_id == yo) => Some(e.clone()),
        _ => None,
    })
}

/// Dónde está una columna en `t`: la interpolación de su plan (contrato, `common.proto`).
fn posicion(e: &pb::Ejercito, t: i64) -> Punto {
    let v = e.plan.as_ref().map(|p| p.vertices.as_slice()).unwrap_or_default();
    let quieto = || e.posicion.clone().unwrap_or_default();
    let Some(primero) = v.first() else { return quieto() };
    if t <= primero.en_ms {
        return primero.p.clone().unwrap_or_default();
    }
    for w in v.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        if t < b.en_ms {
            let (pa, pb_) = (a.p.clone().unwrap_or_default(), b.p.clone().unwrap_or_default());
            let f = (t - a.en_ms) as f64 / (b.en_ms - a.en_ms).max(1) as f64;
            return Punto { x: pa.x + ((pb_.x - pa.x) as f64 * f) as i64, y: pa.y + ((pb_.y - pa.y) as f64 * f) as i64 };
        }
    }
    v.last().and_then(|x| x.p.clone()).unwrap_or_else(quieto)
}

fn distancia(a: &Punto, b: &Punto) -> i64 {
    (((a.x - b.x) as f64).hypot((b.y - a.y) as f64)) as i64
}

/// Sus escuadras que están en el campamento y tienen gente.
fn tropa_en_campamento(a: &Almacen, yo: &str) -> Vec<pb::Escuadron> {
    entidades(a)
        .filter_map(|c| match c {
            Cuerpo::Escuadron(e) if e.heroe_id == yo && e.cantidad > 0 && matches!(e.contenedor.as_ref().and_then(|c| c.donde.clone()), Some(Contenedor::Campamento(_))) => Some(e.clone()),
            _ => None,
        })
        .collect()
}

/// El poder de la leva que lleva en su columna.
fn poder_en_columna(a: &Almacen, yo: &str, columna: &str) -> u32 {
    entidades(a)
        .filter_map(|c| match c {
            Cuerpo::Escuadron(e) if e.heroe_id == yo && matches!(e.contenedor.as_ref().and_then(|c| c.donde.as_ref()), Some(Contenedor::EjercitoId(x)) if x == columna) => {
                Some(e.cantidad * PODER_POR_LANCERO)
            }
            _ => None,
        })
        .sum()
}

fn aceptada(r: &Option<pb::ResultadoOrden>) -> bool {
    r.as_ref().is_some_and(|r| r.resultado == Resultado::OrdenAceptada as i32 || r.resultado == Resultado::OrdenDuplicada as i32)
}

fn a_punto(p: Punto) -> Option<orden_marchar_a::Objetivo> {
    Some(orden_marchar_a::Objetivo { tipo: Some(orden_marchar_a::objetivo::Tipo::Punto(p)) })
}

// ───────────────────────────── Comportamiento ─────────────────────────────

/// El Rey bot acepta toda solicitud de ingreso (§12) y apunta su Facción en la pizarra para que los demás la encuentren.
async fn rey<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>) -> Result<(), Fallo> {
    let Some(f) = ctx.faccion().and_then(|id| faccion(ctx.puerto.observar(), &id)) else { return Ok(()) };
    if f.rey_id.as_deref() != Some(ctx.yo) {
        return Ok(());
    }
    let (yo, id) = (ctx.yo.to_string(), f.id.clone());
    ctx.con_pizarra_en("facciones", |p| p.facciones.insert(yo, id));
    for h in &f.solicitudes_ids {
        let orden = O::ResponderSolicitud(pb::OrdenResponderSolicitud { faccion_id: f.id.clone(), heroe_id: h.clone(), aceptar: true });
        ctx.intentar(&format!("aceptar:{h}"), orden, 10 * 60_000).await?;
    }
    Ok(())
}

/// Mira el anillo alrededor de donde está y apunta en la pizarra los bandidos que ve.
async fn mirar<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, h: &pb::Heroe) -> Result<(), Fallo> {
    let t = ctx.ahora_ms;
    let aqui = match h.ubicacion.as_ref().and_then(|u| u.donde.as_ref()) {
        Some(Donde::CampamentoId(k)) => campamento(ctx.puerto.observar(), k).and_then(|k| k.posicion),
        _ => columna(ctx.puerto.observar(), ctx.yo).map(|e| posicion(&e, t)),
    };
    let Some(p) = aqui else { return Ok(()) };
    let r = pb::Rectangulo { min: Some(Punto { x: p.x - MIRA, y: p.y - MIRA }), max: Some(Punto { x: p.x + MIRA, y: p.y + MIRA }) };
    match ctx.puerto.mirar(r).await {
        Err(Fallo::Vista(_)) => return Ok(()), // sin derecho a ver: piensa con lo que tiene
        r => r?,
    }
    let vistos: Vec<_> = entidades(ctx.puerto.observar())
        .filter_map(|c| match c {
            Cuerpo::CampamentoBandidos(b) => Some((b.id.clone(), (b.posicion.clone().unwrap_or_default(), b.poder, t))),
            _ => None,
        })
        .collect();
    ctx.con_pizarra(|pz| {
        pz.bandidos.retain(|_, (_, _, visto)| t - *visto <= VIGENCIA_BANDIDO_MS);
        pz.bandidos.extend(vistos);
    });
    Ok(())
}

async fn sin_plaza<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, h: pb::Heroe) -> Result<(), Fallo> {
    let dentro = match h.ubicacion.as_ref().and_then(|u| u.donde.as_ref()) {
        Some(Donde::CampamentoId(k)) => Some(k.clone()),
        _ => None,
    };
    let Some(faccion_id) = h.faccion_id.clone() else {
        if dentro.is_some() {
            buscar_faccion(ctx, &h).await?;
        }
        return Ok(());
    };
    ctx.memoria.solicitud = None;
    if mudarse(ctx, &faccion_id, &dentro).await? {
        return Ok(());
    }
    let Some(casa) = h.residencia_id.clone().filter(|r| r.starts_with("camp-")) else { return Ok(()) };
    match dentro {
        Some(_) => en_el_campamento(ctx, &casa).await,
        None => en_campo(ctx, &h, &casa).await,
    }
}

/// D57: el líder de los amigos y el solitario crean la suya; los demás piden entrar (los amigos, a la de su líder) y, sin respuesta en 2 h, crean la suya.
async fn buscar_faccion<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, h: &pb::Heroe) -> Result<(), Fallo> {
    let crear = |nombre: String| O::CrearFaccion(pb::OrdenCrearFaccion { nombre, sigilo: None });
    let funda = match (&ctx.memoria.solicitud, ctx.perfil) {
        (Some((_, desde)), _) => ctx.ahora_ms - desde >= ESPERA_SOLICITUD_MS,
        (None, Perfil::Solitario) => true,
        (None, Perfil::Amigos { lider }) => lider == ctx.yo,
        (None, Perfil::Tardio) => false,
    };
    if funda {
        ctx.memoria.solicitud = None;
        let nombre = format!("Casa de {}", h.display_name);
        let r = ctx.intentar("crear_faccion", crear(nombre.clone()), ESPERA_TRAS_RECHAZO_MS).await?;
        // Otro ya se llama así (restos de otra corrida en la misma partida): se distingue por el id.
        if r.as_ref().and_then(|r| r.rechazo.as_ref()).is_some_and(|x| x.codigo.contains("nombre")) {
            ctx.puerto.actuar(crear(format!("{nombre} ({})", ctx.yo))).await?;
        }
        return Ok(());
    }
    if ctx.memoria.solicitud.is_some() {
        return Ok(());
    }
    let lider = match ctx.perfil {
        Perfil::Amigos { lider } => Some(lider.clone()),
        _ => None,
    };
    let destino = ctx.con_pizarra_en("facciones", |p| match &lider {
        Some(l) => p.facciones.get(l).cloned(),
        None => p.facciones.values().next().cloned(),
    });
    let Some(destino) = destino else { return Ok(()) }; // el líder aún no la ha creado
    let r = ctx.intentar("solicitar_ingreso", O::SolicitarIngreso(pb::OrdenSolicitarIngreso { faccion_id: destino.clone() }), 10 * 60_000).await?;
    if aceptada(&r) {
        ctx.memoria.solicitud = Some((destino, ctx.ahora_ms));
    }
    Ok(())
}

/// Si su Facción tiene una plaza que conoce, va a vivir a ella: sale del campamento con lo suyo, cambia de residencia y marcha.
async fn mudarse<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, faccion_id: &str, dentro: &Option<String>) -> Result<bool, Fallo> {
    if matches!(ctx.memoria.plan, Some(Plan::Mudarse)) {
        return Ok(true);
    }
    let plaza = entidades(ctx.puerto.observar()).find_map(|c| match c {
        Cuerpo::Asentamiento(a) if a.faccion_id == faccion_id => Some(a.id.clone()),
        _ => None,
    });
    let Some(plaza) = plaza else { return Ok(false) };
    if let Some(k) = dentro {
        if !salir(ctx, k, false).await? {
            return Ok(false);
        }
    }
    let r = ctx.intentar(&format!("mudarse:{plaza}"), O::CambiarResidencia(pb::OrdenCambiarResidencia { destino_id: plaza.clone(), heroe_id: ctx.yo.into() }), ESPERA_TRAS_RECHAZO_MS).await?;
    if !aceptada(&r) {
        return Ok(false);
    }
    let objetivo = Some(orden_marchar_a::Objetivo { tipo: Some(orden_marchar_a::objetivo::Tipo::AsentamientoId(plaza)) });
    ctx.puerto.actuar(O::MarcharA(pb::OrdenMarcharA { heroe_id: ctx.yo.into(), objetivo })).await?;
    ctx.memoria.plan = Some(Plan::Mudarse);
    Ok(true)
}

/// Sale del campamento, con su tropa (`con_tropa`) o sin ella; el rumbo se da después con `marchar_a`, como el batch.
async fn salir<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, campamento: &str, con_tropa: bool) -> Result<bool, Fallo> {
    let escuadron_ids = if con_tropa { tropa_en_campamento(ctx.puerto.observar(), ctx.yo).into_iter().map(|e| e.id).collect() } else { vec![] };
    let o = O::SalirDelCampamento(pb::OrdenSalirDelCampamento { campamento_id: campamento.into(), heroe_id: ctx.yo.into(), escuadron_ids, carga: None, politica_de_union: None, objetivo: None });
    Ok(aceptada(&ctx.intentar(&format!("salir:{campamento}"), o, 10 * 60_000).await?))
}

/// Dentro de su campamento: la leva, y salir a cazar lo que puede vencer o, sin presa conocida, a explorar el anillo.
async fn en_el_campamento<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, casa: &str) -> Result<(), Fallo> {
    let a = ctx.puerto.observar();
    let tropa = tropa_en_campamento(a, ctx.yo);
    if !tropa.iter().any(|e| e.prestada_por_campamento_id.is_some()) {
        ctx.intentar("prestamo", O::PedirPrestamo(pb::OrdenPedirPrestamo { tropa_ids: vec![PRESTAMO.into()] }), ESPERA_TRAS_RECHAZO_MS).await?;
    } else {
        ctx.intentar("reponer", O::ReponerPrestamo(pb::OrdenReponerPrestamo {}), ESPERA_TRAS_RECHAZO_MS).await?;
    }
    let a = ctx.puerto.observar();
    let Some(puerta) = campamento(a, casa).and_then(|k| k.posicion) else { return Ok(()) };
    let poder: u32 = tropa_en_campamento(a, ctx.yo).iter().map(|e| e.cantidad * PODER_POR_LANCERO).sum();
    let t = ctx.ahora_ms;
    // La presa: el bandido apuntado del anillo más cercano que puede vencer.
    let presa = ctx.con_pizarra(|p| {
        p.bandidos
            .iter()
            .filter(|(_, (pos, poder_b, _))| *poder_b < poder && distancia(pos, &puerta) <= ANILLO.1)
            .min_by_key(|(id, (pos, _, _))| (distancia(pos, &puerta), (*id).clone()))
            .map(|(id, (pos, _, _))| (id.clone(), pos.clone()))
    });
    if let Some((bandidos, sitio)) = presa {
        if salir(ctx, casa, true).await? {
            ctx.puerto.actuar(O::MarcharA(pb::OrdenMarcharA { heroe_id: ctx.yo.into(), objetivo: a_punto(sitio) })).await?;
            ctx.memoria.plan = Some(Plan::Cazar { bandidos });
        }
        return Ok(());
    }
    // Nadie del anillo sabe de una presa que se pueda: si nadie lo ha recorrido hace poco, uno sale sin tropa (no come) a dar la vuelta.
    let yo = ctx.yo.to_string();
    let toca = ctx.con_pizarra(|p| p.explorador.get(casa).is_none_or(|e| *e == yo) && p.explorado.get(casa).is_none_or(|&en| t - en > VIGENCIA_BANDIDO_MS));
    if toca && salir(ctx, casa, false).await? {
        ctx.con_pizarra(|p| p.explorador.insert(casa.into(), yo));
        let inicio = (t / 60_000) as u32 % VUELTA;
        ctx.memoria.plan = Some(Plan::Explorar { inicio, paso: inicio });
    }
    Ok(())
}

/// Fuera: abre los alijos que pisa y sigue su plan; sin plan, vuelve a casa.
async fn en_campo<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, h: &pb::Heroe, casa: &str) -> Result<(), Fallo> {
    let a = ctx.puerto.observar();
    let Some(col) = columna(a, ctx.yo) else { return Ok(()) };
    let Some(puerta) = campamento(a, casa).and_then(|k| k.posicion) else { return Ok(()) };
    let aqui = posicion(&col, ctx.ahora_ms);
    let parada = col.estado == EstadoColumna::ColumnaEstacionada as i32;
    let alijos: Vec<String> = entidades(a)
        .filter_map(|c| match c {
            Cuerpo::Alijo(x) if x.posicion.as_ref().is_some_and(|p| distancia(p, &aqui) <= RADIO_PUERTA) && !h.alijos_abiertos.contains(&x.id) => Some(x.id.clone()),
            _ => None,
        })
        .collect();
    for alijo in alijos {
        ctx.intentar(&format!("alijo:{alijo}"), O::AbrirAlijo(pb::OrdenAbrirAlijo { alijo_id: alijo.clone() }), ESPERA_TRAS_RECHAZO_MS).await?;
    }
    let yo = ctx.yo.to_string();
    let marchar = |p: Punto| O::MarcharA(pb::OrdenMarcharA { heroe_id: yo.clone(), objetivo: a_punto(p) });
    match ctx.memoria.plan.take() {
        Some(Plan::Explorar { inicio, paso }) if !parada => ctx.memoria.plan = Some(Plan::Explorar { inicio, paso }),
        Some(Plan::Explorar { inicio, paso }) if paso >= inicio + VUELTA => {
            // Vuelta acabada: el anillo queda explorado para la pizarra, y a casa.
            let t = ctx.ahora_ms;
            ctx.con_pizarra(|p| p.explorado.insert(casa.into(), t));
            volver(ctx, casa, &puerta, &aqui, parada).await?;
        }
        Some(Plan::Explorar { inicio, paso }) => {
            // El siguiente punto de la vuelta, a mitad del anillo.
            let radio = (ANILLO.0 + ANILLO.1) as f64 / 2.0;
            let angulo = paso as f64 * std::f64::consts::TAU / VUELTA as f64;
            let p = Punto { x: puerta.x + (radio * angulo.cos()) as i64, y: puerta.y + (radio * angulo.sin()) as i64 };
            // Un punto en el agua o fuera del mapa se rechaza: se salta.
            ctx.puerto.actuar(marchar(p)).await?;
            ctx.memoria.plan = Some(Plan::Explorar { inicio, paso: paso + 1 });
        }
        Some(Plan::Cazar { bandidos }) => {
            let sitio = ctx.con_pizarra(|p| p.bandidos.get(&bandidos).map(|b| b.0.clone()));
            match sitio {
                Some(s) if parada && distancia(&s, &aqui) <= 2 * RADIO_PUERTA => {
                    let objetivo = Some(orden_atacar::Objetivo { tipo: Some(orden_atacar::objetivo::Tipo::CampamentoId(bandidos.clone())) });
                    let r = ctx.puerto.actuar(O::Atacar(pb::OrdenAtacar { heroe_id: ctx.yo.into(), objetivo, declara_guerra: None })).await?;
                    if r.resultado == Resultado::OrdenAceptada as i32 {
                        ctx.con_pizarra(|p| p.bandidos.remove(&bandidos));
                    }
                    ctx.memoria.plan = Some(Plan::Volver);
                    ctx.puerto.actuar(marchar(puerta)).await?;
                }
                // De camino: sigue (su columna ya va); si el bandido ya no está apuntado, vuelve.
                Some(_) if !parada || poder_en_columna(ctx.puerto.observar(), ctx.yo, &col.id) > 0 => {
                    if parada {
                        ctx.puerto.actuar(marchar(sitio.unwrap())).await?;
                    }
                    ctx.memoria.plan = Some(Plan::Cazar { bandidos });
                }
                _ => {
                    ctx.memoria.plan = Some(Plan::Volver);
                    ctx.puerto.actuar(marchar(puerta)).await?;
                }
            }
        }
        Some(Plan::Mudarse) => ctx.memoria.plan = Some(Plan::Mudarse),
        _ => volver(ctx, casa, &puerta, &aqui, parada).await?,
    }
    Ok(())
}

/// A casa: en la puerta, entra y vacía el carro en su almacén personal; si no, marcha a ella.
async fn volver<C: Tipos + ?Sized>(ctx: &mut Contexto<'_, C>, casa: &str, puerta: &Punto, aqui: &Punto, parada: bool) -> Result<(), Fallo> {
    let yo = ctx.yo.to_string();
    ctx.con_pizarra(|p| {
        if p.explorador.get(casa) == Some(&yo) {
            p.explorador.remove(casa);
        }
    });
    if distancia(puerta, aqui) > RADIO_PUERTA {
        ctx.memoria.plan = Some(Plan::Volver);
        if parada {
            ctx.puerto.actuar(O::MarcharA(pb::OrdenMarcharA { heroe_id: yo, objetivo: a_punto(puerta.clone()) })).await?;
        }
        return Ok(());
    }
    if parada {
        ctx.puerto.actuar(O::EntrarEnCampamento(pb::OrdenEntrarEnCampamento { campamento_id: casa.into(), heroe_id: yo.clone() })).await?;
        ctx.puerto.actuar(O::VaciarCarro(pb::OrdenVaciarCarro { heroe_id: yo })).await?;
    }
    Ok(())
}
