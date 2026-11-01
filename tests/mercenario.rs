//! El perfil mercenario contra el servidor real: el bot se ofrece en su tablón, una Facción humana lo contrata para atacar un campamento de bandidos, sale, ataca y, acabado el
//! contrato, vuelve a ofrecerse. Necesita el servidor con los mercenarios por contrato (entrada 48 del motor).

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use bronce_age_bots_brain::{
    acceso, cerebro,
    llegadas::{plan_de_llegadas, Perfil, TipoPerfil},
    runner::{Config, Registro},
    Cerebro, Contexto, Credenciales, Fallo, Proceso, Puerto,
};
use contrato::v1::{self as pb, entidad::Cuerpo, orden::Cuerpo as O, Resultado, TipoCliente, TipoEntidad};

mod comun;

#[derive(Clone, Debug, Default)]
struct Visto {
    residencia: Option<String>,
    contratado: bool,
    /// Tuvo contrato y se quedó sin orden: cumplió su ataque.
    cumplio: bool,
    en_el_tablon: bool,
    hechos: Vec<String>,
    fallos: Vec<String>,
}

type Vistos = Arc<Mutex<BTreeMap<String, Visto>>>;

struct Mira(Vistos);

impl Cerebro for Mira {
    type Memoria = cerebro::Memoria;
    type Pizarra = cerebro::Pizarra;
    async fn pensar(&self, ctx: &mut Contexto<'_, Self>) -> Result<(), Fallo> {
        let hechos: Vec<String> = ctx.hechos.iter().filter(|h| h.codigo.starts_with("mercenarios.")).map(|h| h.codigo.clone()).collect();
        let r = cerebro::pensar(ctx).await;
        let clave = format!("HEROE:{}", ctx.yo);
        let h = ctx.puerto.observar().ambitos.get(&clave).and_then(|a| {
            a.entidades.values().find_map(|c| match c {
                Cuerpo::Heroe(h) if h.id == ctx.yo => Some(h.clone()),
                _ => None,
            })
        });
        let tablon = ctx.puerto.observar().ambitos.values().flat_map(|a| a.entidades.values()).any(|c| matches!(c, Cuerpo::CampamentoMercenarios(k) if k.tablon.iter().any(|o| o.heroe_id == ctx.yo)));
        let mut v = self.0.lock().unwrap();
        let e = v.entry(ctx.yo.to_string()).or_default();
        e.en_el_tablon = tablon;
        e.residencia = h.as_ref().and_then(|h| h.residencia_id.clone());
        e.contratado = h.as_ref().is_some_and(|h| h.contrato.is_some());
        e.cumplio |= h.as_ref().and_then(|h| h.contrato.as_ref()).is_some_and(|c| c.orden.is_none());
        e.hechos.extend(hechos);
        if let Err(f) = &r {
            e.fallos.push(format!("{f:?}"));
        }
        r
    }
}

async fn hasta(que: &str, segundos: u64, mut f: impl FnMut() -> bool, vistos: &Vistos) {
    for _ in 0..segundos * 10 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no pasó: {que}\n{:#?}", vistos.lock().unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn se_ofrece_cumple_y_vuelve_a_ofrecerse() {
    let datos = tempfile::tempdir().unwrap();
    let Some((_servidor, dir)) = comun::servidor(datos.path()).await else {
        eprintln!("sin binario del servidor o sin artefacto de mundo: se omite");
        return;
    };
    let dias = 6.0 / 86_400.0;
    let semilla = (0..1000).find(|&s| plan_de_llegadas(s, 6, dias).iter().any(|l| l.perfil == TipoPerfil::Mercenario)).expect("una semilla con un mercenario");
    let ruta = datos.path().join("registro.json");
    let cfg = Config { servidor: dir.clone(), codigo_bots: "bots".into(), registro: ruta.clone(), total: 6, dias_llegada: dias, semilla, cada_ms: 1_000, siempre: true };
    let vistos: Vistos = Default::default();
    let p = Proceso::arrancar(cfg, Mira(vistos.clone())).await.expect("arrancar");

    // El mercenario se ofrece solo en su campamento.
    let mut merc = None;
    hasta(
        "llega el mercenario",
        60,
        || {
            merc = Registro::leer(&ruta).unwrap().and_then(|r| r.bots.iter().find(|b| b.perfil == Perfil::Mercenario).map(|b| b.heroe_id.clone()));
            merc.is_some()
        },
        &vistos,
    )
    .await;
    let merc = merc.unwrap();
    let ofrecido = |v: &Vistos| v.lock().unwrap().get(&merc).is_some_and(|x| x.hechos.iter().any(|h| h == "mercenarios.ofrecido"));
    hasta("se ofrece", 60, || ofrecido(&vistos), &vistos).await;
    let campamento = vistos.lock().unwrap()[&merc].residencia.clone().expect("reside en su campamento");

    // Un Rey humano, en ese campamento, con oro en el carro.
    let c = Credenciales { nick: "rey-humano".into(), clave: "clave del rey".into() };
    acceso::registrar(&dir, &c, "").await.expect("alta");
    let mut rey = Puerto::entrar_como(&dir, c, TipoCliente::ClienteUnity).await.expect("entrar");
    let casa = rey.bienvenida.campamentos_para_elegir.iter().find(|k| k.campamento_id == campamento).and_then(|k| k.posicion.clone()).expect("su campamento");
    let r = rey.actuar(O::CrearHeroe(pb::OrdenCrearHeroe { display_name: "Rey".into(), campamento_id: campamento.clone(), ..Default::default() })).await.unwrap();
    assert_eq!(r.resultado, Resultado::OrdenAceptada as i32, "{r:?}");
    let yo = r.creadas.iter().find(|c| c.entidad == TipoEntidad::Heroe as i32).unwrap().id.clone();
    let r = rey.actuar(O::CrearFaccion(pb::OrdenCrearFaccion { nombre: "Humanos".into(), sigilo: None })).await.unwrap();
    assert_eq!(r.resultado, Resultado::OrdenAceptada as i32, "{r:?}");
    comun::dar_almacen(&dir, &yo, "oro", 5_000_000.0).await;
    let r = rey.actuar(O::PedirPrestamo(pb::OrdenPedirPrestamo { tropa_ids: vec!["milicia_lanceros".into()] })).await.unwrap();
    assert_eq!(r.resultado, Resultado::OrdenAceptada as i32, "{r:?}");
    let escuadron_ids = r.creadas.iter().filter(|c| c.entidad == TipoEntidad::Escuadron as i32).map(|c| c.id.clone()).collect();
    let carga = Some(pb::Cantidades { por_id: [("oro".to_string(), 400_000)].into_iter().collect() });
    let r = rey.actuar(O::SalirDelCampamento(pb::OrdenSalirDelCampamento { campamento_id: campamento.clone(), heroe_id: yo.clone(), escuadron_ids, carga, ..Default::default() })).await.unwrap();
    assert_eq!(r.resultado, Resultado::OrdenAceptada as i32, "{r:?}");

    // Un campamento de bandidos a la vista del Rey.
    rey.mirar(pb::Rectangulo { min: Some(pb::Punto { x: casa.x - 40_000, y: casa.y - 40_000 }), max: Some(pb::Punto { x: casa.x + 40_000, y: casa.y + 40_000 }) }).await.expect("mirar");
    let bandidos = rey.observar().ambitos.values().flat_map(|a| a.entidades.values()).filter_map(|c| match c {
        Cuerpo::CampamentoBandidos(b) => Some((b.poder, b.id.clone())),
        _ => None,
    });
    let (_, bandidos) = bandidos.min().expect("hay bandidos cerca");

    // Lo contrata para atacarlos.
    let objetivo = Some(pb::ObjetivoMercenario { tipo: Some(pb::objetivo_mercenario::Tipo::CampamentoId(bandidos)) });
    let r = rey.actuar(O::ContratarMercenario(pb::OrdenContratarMercenario { mercenario_id: merc.clone(), trabajo: "atacar".into(), objetivo, plazo_dias: Some(1), residencia_asentamiento_id: None })).await.unwrap();
    assert_eq!(r.resultado, Resultado::OrdenAceptada as i32, "{r:?}");

    comun::acelerar(&dir, 1440).await;
    hasta("cumple la orden", 120, || vistos.lock().unwrap()[&merc].cumplio, &vistos).await;
    hasta("acaba el contrato", 120, || !vistos.lock().unwrap()[&merc].contratado, &vistos).await;
    hasta("vuelve a ofrecerse", 120, || vistos.lock().unwrap()[&merc].en_el_tablon, &vistos).await;
    let v = vistos.lock().unwrap()[&merc].clone();
    p.parar().await.expect("parar");
    assert!(!v.contratado && v.fallos.is_empty(), "{v:#?}");
}
