//! El runner contra el servidor real (7D): llegan seis bots a la vez, en paralelo (un grupo de cinco amigos en el mismo campamento y uno más), piensan a su ritmo con la pizarra de su Facción y,
//! tras parar y volver a arrancar con el mismo registro, siguen los mismos héroes sin cuentas nuevas.

use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use bronce_age_bots_brain::{llegadas::Perfil, runner::Registro, runner::Config, Cerebro, Contexto, Fallo, Proceso};

mod comun;

/// Cuántas veces un bot empezó a pensar con el mapa en pausa: el runner lo cierra al acabar cada turno dentro de un sitio, y estos nacen en un campamento (2026-12-07).
static EN_PAUSA: AtomicUsize = AtomicUsize::new(0);

/// Un cerebro que solo apunta: cuántas veces piensa cada uno y en qué campamento reside. Y mira el mapa, como el de verdad.
#[derive(Clone, Default)]
struct Apunta(Arc<AtomicUsize>);

impl Cerebro for Apunta {
    type Memoria = u32;
    type Pizarra = HashSet<String>;
    async fn pensar(&self, ctx: &mut Contexto<'_, Self>) -> Result<(), Fallo> {
        *ctx.memoria += 1;
        let yo = ctx.yo.to_string();
        ctx.con_pizarra(|p| p.insert(yo));
        if ctx.puerto.vista_en_pausa {
            EN_PAUSA.fetch_add(1, Ordering::Relaxed);
        }
        let (min, max) = (contrato::v1::Punto { x: 0, y: 0 }, contrato::v1::Punto { x: 90_000, y: 90_000 });
        ctx.puerto.mirar(contrato::v1::Rectangulo { min: Some(min), max: Some(max) }).await?;
        assert!(!ctx.puerto.vista_en_pausa, "mirar la reanuda");
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

fn config(dir: &str, registro: std::path::PathBuf) -> Config {
    Config {
        servidor: dir.into(),
        codigo_bots: "bots".into(),
        registro,
        total: 6,
        // Todos a la vez: las dos llegadas nacen en paralelo (2026-12-08).
        dias_llegada: 0.0,
        semilla: 3,
        cada_ms: 500,
        siempre: true,
        lugares: Default::default(),
    }
}

async fn hasta(que: &str, mut cond: impl FnMut() -> bool) {
    for _ in 0..600 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no pasó: {que}");
}

#[tokio::test(flavor = "multi_thread")]
async fn llegan_piensan_y_vuelven_con_los_mismos_heroes() {
    let datos = tempfile::tempdir().unwrap();
    let Some((_servidor, dir)) = comun::servidor(datos.path()).await else {
        eprintln!("sin binario del servidor o sin artefacto de mundo: se omite");
        return;
    };
    let ruta = datos.path().join("registro.json");
    let leer = || Registro::leer(&ruta).unwrap();

    let pensado = Arc::new(AtomicUsize::new(0));
    let p = Proceso::arrancar(config(&dir, ruta.clone()), Apunta(pensado.clone())).await.expect("arrancar");
    hasta("llegan los seis", || leer().is_some_and(|r| r.bots.len() == 6)).await;
    hasta("piensan todos", || pensado.load(Ordering::Relaxed) >= 18).await;
    p.parar().await.expect("parar");

    let r = leer().unwrap();
    assert_eq!(r.llegadas_hechas, 2, "un grupo de amigos y uno más");
    // Las dos llegadas nacen a la vez: el orden del registro no es el del plan.
    let amigos: Vec<_> = r.bots.iter().filter(|b| matches!(b.perfil, Perfil::Amigos { .. })).collect();
    assert_eq!(amigos.len(), 5, "{:?}", r.bots);
    let Perfil::Amigos { lider } = &amigos[0].perfil else { unreachable!() };
    assert!(amigos.iter().all(|b| b.perfil == amigos[0].perfil) && amigos.iter().any(|b| &b.heroe_id == lider), "{:?}", r.bots);
    let nicks: HashSet<_> = r.bots.iter().map(|b| b.cuenta.nick.clone()).collect();
    assert_eq!((nicks.len(), r.fallidas), (6, 0), "cada llegada con sus cuentas, sin choques");
    let heroes: HashSet<_> = r.bots.iter().map(|b| b.heroe_id.clone()).collect();
    assert_eq!(heroes.len(), 6);
    assert!(EN_PAUSA.load(Ordering::Relaxed) >= 12, "tras pensar el mapa queda en pausa: {}", EN_PAUSA.load(Ordering::Relaxed));

    // Otra vez con el mismo registro: los mismos héroes vuelven a pensar y nadie más llega.
    let antes = pensado.load(Ordering::Relaxed);
    let p = Proceso::arrancar(config(&dir, ruta.clone()), Apunta(pensado.clone())).await.expect("rearrancar");
    hasta("vuelven a pensar", || pensado.load(Ordering::Relaxed) >= antes + 12).await;
    p.parar().await.expect("parar otra vez");
    let r2 = leer().unwrap();
    assert_eq!((r2.bots.len(), r2.llegadas_hechas, &r2.serie), (6, 2, &r.serie));
    assert_eq!(r2.bots.iter().map(|b| b.heroe_id.clone()).collect::<HashSet<_>>(), heroes);
}
