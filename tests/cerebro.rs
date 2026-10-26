//! El cerebro sin plaza contra el servidor real (7E): seis bots llegan, el líder de los amigos crea su Facción, sus cuatro amigos piden entrar y él los acepta, el sexto (un
//! tardío) entra en ella, y uno sale del campamento a explorar el anillo.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use bronce_age_bots_brain::{
    cerebro,
    runner::{Config, Registro},
    Cerebro, Contexto, Fallo, Proceso,
};
use contrato::v1::entidad::Cuerpo;

mod comun;

/// Lo que se vio de cada héroe al pensar: su Facción y si salió alguna vez del campamento.
type Visto = Arc<Mutex<BTreeMap<String, (Option<String>, bool)>>>;

struct Mira(Visto);

impl Cerebro for Mira {
    type Memoria = cerebro::Memoria;
    type Pizarra = cerebro::Pizarra;
    async fn pensar(&self, ctx: &mut Contexto<'_, Self>) -> Result<(), Fallo> {
        // Mira con el mismo contexto: el cerebro de verdad piensa con sus tipos.
        let r = cerebro::pensar(ctx).await;
        let fuera = ctx.puerto.observar().ambitos.values().flat_map(|a| a.entidades.values()).any(|c| matches!(c, Cuerpo::Ejercito(e) if e.participantes.iter().any(|p| p.heroe_id == ctx.yo)));
        let mut v = self.0.lock().unwrap();
        let e = v.entry(ctx.yo.to_string()).or_default();
        e.0 = ctx.faccion();
        e.1 |= fuera;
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
    let cfg = Config { servidor: dir, codigo_bots: "bots".into(), registro: ruta.clone(), total: 6, dias_llegada: 6.0 / 86_400.0, semilla: 3, cada_ms: 1_000, siempre: true };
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

/// A mano: una hora de mundo con el reloj ×60 y la traza de órdenes (`BOTS_TRAZA=1 cargo test --test cerebro -- --ignored --nocapture`).
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn una_hora_a_x60() {
    let datos = tempfile::tempdir().unwrap();
    let Some((_servidor, dir)) = comun::servidor(datos.path()).await else { return };
    comun::acelerar(&dir, 60).await;
    let cfg = Config { servidor: dir, codigo_bots: "bots".into(), registro: datos.path().join("registro.json"), total: 12, dias_llegada: 0.01, semilla: 3, cada_ms: 300_000, siempre: true };
    let p = Proceso::arrancar(cfg, Mira(Default::default())).await.expect("arrancar");
    tokio::time::sleep(Duration::from_secs(60)).await;
    p.parar().await.expect("parar");
}
