//! El cerebro sin plaza contra el servidor real (7E): seis bots llegan, el líder de los amigos crea su Facción, sus cuatro amigos piden entrar y él los acepta, el sexto (un
//! tardío) entra en ella, y uno sale del campamento a explorar el anillo.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use bronce_age_bots_brain::{
    cerebro,
    runner::{Config, Lugares, Registro},
    Cerebro, Contexto, Fallo, Proceso,
};
use contrato::v1::entidad::Cuerpo;

mod comun;

/// Lo que se vio de cada héroe al pensar: su Facción, si salió alguna vez del campamento, dónde reside y cuántos iban, como mucho, en su columna con la Caravana de Fundación.
type Visto = Arc<Mutex<BTreeMap<String, (Option<String>, bool, Option<String>, usize)>>>;

struct Mira(Visto);

impl Cerebro for Mira {
    type Memoria = cerebro::Memoria;
    type Pizarra = cerebro::Pizarra;
    async fn pensar(&self, ctx: &mut Contexto<'_, Self>) -> Result<(), Fallo> {
        // Mira con el mismo contexto: el cerebro de verdad piensa con sus tipos.
        let r = cerebro::pensar(ctx).await;
        let columna = ctx.puerto.observar().ambitos.values().flat_map(|a| a.entidades.values()).find_map(|c| match c {
            Cuerpo::Ejercito(e) if e.participantes.iter().any(|p| p.heroe_id == ctx.yo) => Some(e.clone()),
            _ => None,
        });
        let mut v = self.0.lock().unwrap();
        let e = v.entry(ctx.yo.to_string()).or_default();
        e.0 = ctx.faccion();
        e.1 |= columna.is_some();
        e.3 = e.3.max(columna.filter(|c| c.caravana_fundacion_id.is_some()).map_or(0, |c| c.participantes.len()));
        e.2 = ctx.puerto.observar().ambitos.values().flat_map(|a| a.entidades.values()).find_map(|c| match c {
            Cuerpo::Heroe(h) if h.id == ctx.yo => h.residencia_id.clone(),
            _ => None,
        });
        r
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sin_plaza_forman_faccion_y_salen() {
    let datos = tempfile::tempdir().unwrap();
    let Some((_servidor, dir)) = comun::servidor(datos.path()).await else {
        eprintln!("sin binario del servidor o sin artefacto de mundo: se omite");
        return;
    };
    let ruta = datos.path().join("registro.json");
    let cfg = Config { servidor: dir, codigo_bots: "bots".into(), registro: ruta.clone(), total: 6, dias_llegada: 6.0 / 86_400.0, semilla: 3, cada_ms: 1_000, siempre: true, lugares: Default::default() };
    let visto: Visto = Default::default();
    let p = Proceso::arrancar(cfg, Mira(visto.clone())).await.expect("arrancar");
    let mut listo = false;
    for _ in 0..900 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let Some(r) = Registro::leer(&ruta).unwrap().filter(|r| r.bots.len() == 6) else { continue };
        let v = visto.lock().unwrap();
        let f = |i: usize| v.get(&r.bots[i].heroe_id).and_then(|x| x.0.clone());
        let amigos = f(0).is_some() && (1..5).all(|i| f(i) == f(0));
        // El sexto (con la semilla 3, un tardío) entra en una que ya existe.
        let sexto = f(5).is_some();
        // Sin presa conocida sale uno por campamento a explorar; los demás esperan dentro.
        let salen = r.bots.iter().any(|b| v.get(&b.heroe_id).is_some_and(|x| x.1));
        if amigos && sexto && salen {
            listo = true;
            break;
        }
    }
    let v = visto.lock().unwrap().clone();
    p.parar().await.expect("parar");
    assert!(listo, "{v:#?}\n{:#?}", Registro::leer(&ruta).unwrap());
}

/// A mano: un minuto real con el reloj ×`BOTS_FACTOR` (60: una hora de mundo) y la traza de órdenes (`BOTS_TRAZA=1 cargo test --test cerebro -- --ignored --nocapture`).
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn una_hora_a_x60() {
    let datos = tempfile::tempdir().unwrap();
    let Some((_servidor, dir)) = comun::servidor(datos.path()).await else { return };
    comun::acelerar(&dir, std::env::var("BOTS_FACTOR").ok().and_then(|f| f.parse().ok()).unwrap_or(60)).await;
    let cfg = Config { servidor: dir, codigo_bots: "bots".into(), registro: datos.path().join("registro.json"), total: 12, dias_llegada: 0.01, semilla: 3, cada_ms: 300_000, siempre: true, lugares: Default::default() };
    let p = Proceso::arrancar(cfg, Mira(Default::default())).await.expect("arrancar");
    tokio::time::sleep(Duration::from_secs(60)).await;
    p.parar().await.expect("parar");
}

/// Arranca `total` bots con la `semilla`, da a cada uno el fondo de la Caravana de Fundación en su almacén (administración, solo para la prueba) y mira durante `segundos`
/// reales (reloj ×60) hasta que `basta` con lo visto.
async fn con_el_fondo(total: u32, semilla: u64, segundos: u64, basta: impl Fn(&BTreeMap<String, (Option<String>, bool, Option<String>, usize)>) -> bool) -> Option<BTreeMap<String, (Option<String>, bool, Option<String>, usize)>> {
    let datos = tempfile::tempdir().unwrap();
    let (_servidor, dir) = comun::servidor(datos.path()).await?;
    comun::acelerar(&dir, 60).await;
    let ruta = datos.path().join("registro.json");
    // Todos en el mismo campamento: fundar sale con los de la Facción que están en él.
    let lugares = Lugares { campamentos: vec!["camp-0".into()], por_campamento: 0 };
    let cfg = Config { servidor: dir.clone(), codigo_bots: "bots".into(), registro: ruta.clone(), total, dias_llegada: 1.0 / 86_400.0, semilla, cada_ms: 60_000, siempre: true, lugares };
    let visto: Visto = Default::default();
    let p = Proceso::arrancar(cfg, Mira(visto.clone())).await.expect("arrancar");
    let heroes = loop {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if let Some(r) = Registro::leer(&ruta).unwrap().filter(|r| r.bots.len() == total as usize) {
            break r.bots.into_iter().map(|b| b.heroe_id).collect::<Vec<_>>();
        }
    };
    for h in &heroes {
        for (recurso, n) in [("madera", 64), ("piedra", 8), ("trigo", 40), ("oro", 40)] {
            comun::dar_almacen(&dir, h, recurso, (n * 1000) as f64).await;
        }
    }
    for _ in 0..segundos * 10 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if basta(&visto.lock().unwrap()) {
            break;
        }
    }
    p.parar().await.expect("parar");
    let v = visto.lock().unwrap().clone();
    Some(v)
}

fn fundo(v: &BTreeMap<String, (Option<String>, bool, Option<String>, usize)>) -> bool {
    v.values().any(|x| x.2.as_deref().is_some_and(|r| r.starts_with("as-")))
}

/// Con el fondo, un solitario compra la caravana pero no funda: nunca sale solo. Tres de la misma Facción (un solitario que la crea y dos tardíos que entran), con todas
/// las tropas prestadas, salen juntos en un ejército con la caravana y fundan.
#[tokio::test(flavor = "multi_thread")]
async fn con_el_fondo_compra_la_caravana_y_funda() {
    let Some(solo) = con_el_fondo(1, 3, 90, fundo).await else {
        eprintln!("sin binario del servidor o sin artefacto de mundo: se omite");
        return;
    };
    assert!(!fundo(&solo), "un solitario no funda: {solo:#?}");
    use bronce_age_bots_brain::llegadas::{plan_de_llegadas, TipoPerfil};
    let semilla = (0..)
        .find(|s| {
            let mut p: Vec<String> = plan_de_llegadas(*s, 3, 1.0 / 86_400.0).into_iter().map(|l| format!("{:?}", l.perfil)).collect();
            p.sort();
            p == [format!("{:?}", TipoPerfil::Solitario), format!("{:?}", TipoPerfil::Tardio), format!("{:?}", TipoPerfil::Tardio)]
        })
        .unwrap();
    let tres = con_el_fondo(3, semilla, 600, |v| fundo(v) && v.values().any(|x| x.3 >= 3)).await.unwrap();
    let facciones: std::collections::BTreeSet<_> = tres.values().map(|x| x.0.clone()).collect();
    assert_eq!(facciones.len(), 1, "los tres en la misma Facción: {tres:#?}");
    assert!(fundo(&tres) && tres.values().any(|x| x.3 >= 3), "fundan, los tres en la columna de la caravana: {tres:#?}");
}
