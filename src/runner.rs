//! El runner de bots (`Docs/Arquitectura/12_NPC_Fuera_Del_Motor.md` §3 y §13 del motor): un proceso aparte que maneja a todos los bots de una partida por su [`Puerto`], como el
//! `ProcesoDeBots` de TypeScript.
//!
//! - **Altas**: el plan de llegadas (D56, D57) cuenta desde que el proceso empezó en la partida; cada bot es una cuenta de bot nueva que nace en un campamento, el de menos residentes,
//!   y los que llegan juntos van al mismo.
//! - **Registro** (JSON): las cuentas de sus bots, su héroe y su perfil, y cuántas llegadas lleva, para volver a entrar con los mismos héroes tras un reinicio. Es lo único que guarda.
//! - **Horario** (D55): fuera de sus horas el bot da `desconectarse` y cierra la conexión, como quien cierra el cliente; al volver, `conectarse`.
//! - **Ritmo**: piensa cada [`Config::cada_ms`] de mundo con un desfase propio, y antes si le llega un hecho que lo nombra.
//! - **Memoria desechable** y **pizarra de Facción**: las define el [`Cerebro`]; viven en el proceso y se pierden al reiniciar (el bot rehace su plan mirando el mundo).
//!
//! Cada bot es una tarea con su conexión: un fallo de uno se avisa y no para a los demás. El reloj lo lleva una cuenta sin héroe, el «reloj».

use std::{
    collections::HashMap,
    future::Future,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use contrato::v1::{orden::Cuerpo as O, EventoDominio, OrdenConectarse, OrdenCrearHeroe, OrdenDesconectarse, Reloj, Resultado, ResultadoOrden, TipoEntidad};
use serde::{Deserialize, Serialize};
use tokio::{sync::watch, task::JoinSet};

use crate::{
    acceso,
    azar::{hash, Azar},
    llegadas::{self, Llegada, Perfil, TipoPerfil},
    puerto::{self, Puerto},
    Credenciales, Fallo,
};

/// Lo que decide un bot. Su memoria y la pizarra de su Facción son suyas: el runner solo las guarda.
pub trait Cerebro: Send + Sync + 'static {
    type Memoria: Default + Send + 'static;
    type Pizarra: Default + Send + 'static;
    fn pensar(&self, ctx: &mut Contexto<'_, Self>) -> impl Future<Output = Result<(), Fallo>> + Send;
}

/// Lo que recibe un cerebro al pensar.
pub struct Contexto<'a, C: Cerebro + ?Sized> {
    /// Su héroe.
    pub yo: &'a str,
    pub perfil: &'a Perfil,
    pub puerto: &'a mut Puerto,
    pub memoria: &'a mut C::Memoria,
    pub azar: &'a mut Azar,
    /// Los hechos que llegaron desde la última vez que pensó.
    pub hechos: Vec<EventoDominio>,
    /// El instante de mundo en que piensa.
    pub ahora_ms: i64,
    esperas: &'a mut HashMap<String, i64>,
    pizarras: &'a Mutex<HashMap<String, C::Pizarra>>,
    refuerzos: &'a Mutex<Vec<String>>,
}

/// Lo que espera un bot tras un rechazo, por defecto: media hora de mundo.
pub const ESPERA_TRAS_RECHAZO_MS: i64 = 30 * 60_000;

impl<C: Cerebro + ?Sized> Contexto<'_, C> {
    /// Su Facción: la del ámbito `FACCION` que tiene abierto.
    pub fn faccion(&self) -> Option<String> {
        self.puerto.observar().ambitos.keys().find_map(|k| k.strip_prefix("FACCION:").map(String::from))
    }

    /// La pizarra de su Facción (o la suya, si aún no tiene): lo que se cuentan sus bots, como amigos por el chat de voz.
    pub fn con_pizarra<R>(&self, f: impl FnOnce(&mut C::Pizarra) -> R) -> R {
        let clave = self.faccion().unwrap_or_else(|| format!("sin-faccion:{}", self.yo));
        self.con_pizarra_en(&clave, f)
    }

    /// Una pizarra por su nombre, para lo que comparten bots que aún no son de la misma Facción (unos amigos que acaban de llegar).
    pub fn con_pizarra_en<R>(&self, clave: &str, f: impl FnOnce(&mut C::Pizarra) -> R) -> R {
        f(self.pizarras.lock().unwrap().entry(clave.into()).or_default())
    }

    /// Una plaza nueva de `faccion`: el runner da de alta [`REFUERZOS`] cuentas que piden entrar en ella (§16).
    pub fn pedir_refuerzos(&self, faccion: &str) {
        self.refuerzos.lock().unwrap().push(faccion.into());
    }

    /// No intenta `clave` hasta pasados `espera_ms` de mundo, aunque lo último saliera bien (una orden de mercado que ya está puesta).
    pub fn esperar(&mut self, clave: &str, espera_ms: i64) {
        self.esperas.insert(clave.into(), self.ahora_ms + espera_ms);
    }

    /// Como [`Puerto::actuar`], pero tras un rechazo no se reintenta la misma `clave` hasta pasados `espera_ms` de mundo (`None`: se dejó sin intentar). El rechazo es información.
    pub async fn intentar(&mut self, clave: &str, cuerpo: O, espera_ms: i64) -> Result<Option<ResultadoOrden>, Fallo> {
        if self.esperas.get(clave).is_some_and(|&hasta| hasta > self.ahora_ms) {
            return Ok(None);
        }
        let r = self.puerto.actuar(cuerpo).await?;
        if r.resultado == Resultado::OrdenRechazada as i32 {
            self.esperas.insert(clave.into(), self.ahora_ms + espera_ms);
        } else {
            self.esperas.remove(clave);
        }
        Ok(Some(r))
    }
}

pub struct Config {
    /// `127.0.0.1:7878`.
    pub servidor: String,
    pub codigo_bots: String,
    /// Dónde guarda su registro.
    pub registro: PathBuf,
    pub total: u32,
    pub dias_llegada: f64,
    pub semilla: u64,
    /// Cada cuánto piensa un bot, en ms de mundo. ponytail: 5 min como en TypeScript, a calibrar con batch.
    pub cada_ms: i64,
    /// Sin horario: conectados todo el día (pruebas).
    pub siempre: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BotRegistrado {
    pub cuenta: Credenciales,
    pub heroe_id: String,
    pub perfil: Perfil,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Registro {
    /// El mundo de la partida: con otro, los héroes del registro no existen.
    pub mundo_hash: String,
    /// Hace únicos los nicks de este registro.
    pub serie: String,
    /// El instante de mundo en que el proceso empezó en la partida: las llegadas cuentan desde ahí.
    pub inicio_ms: i64,
    pub llegadas_hechas: usize,
    pub reloj: Credenciales,
    pub bots: Vec<BotRegistrado>,
}

impl Registro {
    pub fn leer(ruta: &std::path::Path) -> Result<Option<Self>, Fallo> {
        match std::fs::read_to_string(ruta) {
            Ok(t) => serde_json::from_str(&t).map(Some).map_err(|e| Fallo::Registro(format!("{}: {e}", ruta.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Fallo::Registro(format!("{}: {e}", ruta.display()))),
        }
    }

    /// Escribe al lado y renombra: un corte a mitad no deja un registro roto.
    fn guardar(&self, ruta: &std::path::Path) -> Result<(), Fallo> {
        let tmp = ruta.with_extension("tmp");
        let fallo = |e: std::io::Error| Fallo::Registro(format!("{}: {e}", ruta.display()));
        std::fs::write(&tmp, serde_json::to_string_pretty(self).unwrap()).map_err(fallo)?;
        std::fs::rename(&tmp, ruta).map_err(fallo)
    }
}

type Pizarras<C> = Arc<Mutex<HashMap<String, <C as Cerebro>::Pizarra>>>;
type RelojCompartido = Arc<Mutex<(Reloj, Instant)>>;
type Refuerzos = Arc<Mutex<Vec<String>>>;

/// Los héroes nuevos que trae cada fundación de un bot (§16; pregunta 5 de la fase 7: altas del runner, que llegan por el camino de cualquier jugador).
pub const REFUERZOS: u32 = 5;

/// El proceso en marcha.
pub struct Proceso {
    parar: watch::Sender<bool>,
    tarea: tokio::task::JoinHandle<Result<(), Fallo>>,
}

impl Proceso {
    /// Recupera el registro (o lo crea, con su cuenta del reloj), vuelve a poner a jugar a sus bots y sigue con las llegadas.
    pub async fn arrancar<C: Cerebro>(cfg: Config, cerebro: C) -> Result<Self, Fallo> {
        let guardado = Registro::leer(&cfg.registro)?;
        let nuevo = guardado.is_none();
        let serie = guardado.as_ref().map_or_else(|| format!("{:x}", ms_epoca() % 0xff_ffff), |r| r.serie.clone());
        let cuenta_reloj = match &guardado {
            Some(r) => r.reloj.clone(),
            None => {
                let c = Credenciales { nick: format!("b{serie}-reloj"), clave: clave_nueva(&serie) };
                acceso::registrar(&cfg.servidor, &c, &cfg.codigo_bots).await?;
                c
            }
        };
        let reloj = Puerto::entrar(&cfg.servidor, cuenta_reloj.clone()).await?;
        let hash_mundo = reloj.bienvenida.mundo.as_ref().map(|m| m.hash.clone()).unwrap_or_default();
        let registro = match guardado {
            Some(r) if r.mundo_hash != hash_mundo => {
                return Err(Fallo::Registro(format!("{} es del mundo {} y el servidor tiene {hash_mundo}: si la partida se regeneró, bórralo", cfg.registro.display(), r.mundo_hash)))
            }
            Some(r) => r,
            None => Registro { mundo_hash: hash_mundo, serie, inicio_ms: reloj.mundo_ms(), llegadas_hechas: 0, reloj: cuenta_reloj, bots: Vec::new() },
        };
        if nuevo {
            registro.guardar(&cfg.registro)?;
        }
        let (parar, rx) = watch::channel(false);
        let tarea = tokio::spawn(bucle(Arc::new(cfg), registro, reloj, Arc::new(cerebro), rx));
        Ok(Self { parar, tarea })
    }

    /// Para el bucle y a los bots (cada uno da `desconectarse` y cierra) y espera a que acaben.
    pub async fn parar(self) -> Result<(), Fallo> {
        let _ = self.parar.send(true);
        self.tarea.await.unwrap_or_else(|e| Err(Fallo::Registro(format!("el runner cayó: {e}"))))
    }
}

async fn bucle<C: Cerebro>(cfg: Arc<Config>, mut registro: Registro, mut reloj: Puerto, cerebro: Arc<C>, mut parar: watch::Receiver<bool>) -> Result<(), Fallo> {
    let pizarras: Pizarras<C> = Default::default();
    let compartido: RelojCompartido = Arc::new(Mutex::new(reloj.reloj()));
    let refuerzos: Refuerzos = Default::default();
    let mut bots = JoinSet::new();
    for b in &registro.bots {
        bots.spawn(jugar(cfg.clone(), b.clone(), None, cerebro.clone(), pizarras.clone(), compartido.clone(), refuerzos.clone(), parar.clone()));
    }
    let plan = llegadas::plan_de_llegadas(cfg.semilla, cfg.total, cfg.dias_llegada);
    let resultado = loop {
        tokio::select! {
            _ = parar.changed() => break Ok(()),
            r = reloj.atender(Duration::from_millis(250)) => if let Err(f) = r { break Err(f) },
        }
        *compartido.lock().unwrap() = reloj.reloj();
        let ahora = reloj.mundo_ms();
        while let Some(l) = plan.get(registro.llegadas_hechas).filter(|l| registro.inicio_ms + l.en_ms <= ahora) {
            for (b, p) in alta(&cfg, &mut registro, l).await {
                bots.spawn(jugar(cfg.clone(), b, Some(p), cerebro.clone(), pizarras.clone(), compartido.clone(), refuerzos.clone(), parar.clone()));
            }
            registro.llegadas_hechas += 1;
            registro.guardar(&cfg.registro)?;
        }
        // ponytail: una petición de refuerzos que llega justo antes de parar se pierde; guardarla en el registro si importa.
        let pedidos: Vec<String> = std::mem::take(&mut *refuerzos.lock().unwrap());
        for faccion in pedidos {
            let l = Llegada { en_ms: 0, grupo: 0, perfil: TipoPerfil::Refuerzo(faccion), cuantos: REFUERZOS };
            for (b, p) in alta(&cfg, &mut registro, &l).await {
                bots.spawn(jugar(cfg.clone(), b, Some(p), cerebro.clone(), pizarras.clone(), compartido.clone(), refuerzos.clone(), parar.clone()));
            }
        }
        while let Some(r) = bots.try_join_next() {
            match r {
                Ok(Err(f)) => eprintln!("bots: un bot dejó de jugar: {f:?}"),
                Err(e) => eprintln!("bots: un bot cayó: {e}"),
                Ok(Ok(())) => {}
            }
        }
    };
    let _ = parar.borrow_and_update();
    while bots.join_next().await.is_some() {}
    reloj.cerrar().await;
    resultado
}

/// Da de alta una llegada: una cuenta de bot y su héroe por cada uno, todos en el campamento que elige el primero (el de menos residentes). Cada uno queda en el registro en cuanto
/// existe; uno que falla se avisa y el grupo sigue sin él.
async fn alta(cfg: &Config, registro: &mut Registro, l: &Llegada) -> Vec<(BotRegistrado, Puerto)> {
    let mut creados: Vec<(BotRegistrado, Puerto)> = Vec::new();
    let mut campamento: Option<String> = None;
    for _ in 0..l.cuantos {
        let n = registro.bots.len() + 1;
        let cuenta = Credenciales { nick: format!("b{}-{n}", registro.serie), clave: clave_nueva(&registro.serie) };
        let nacer = async {
            acceso::registrar(&cfg.servidor, &cuenta, &cfg.codigo_bots).await?;
            let mut p = Puerto::entrar(&cfg.servidor, cuenta.clone()).await?;
            let elegido = campamento.clone().or_else(|| {
                let mut c = p.bienvenida.campamentos_para_elegir.clone();
                c.sort_by(|a, b| a.residentes.cmp(&b.residentes).then_with(|| a.campamento_id.cmp(&b.campamento_id)));
                c.first().map(|c| c.campamento_id.clone())
            });
            let elegido = elegido.ok_or_else(|| Fallo::Registro("no hay campamentos donde nacer".into()))?;
            let r = p.actuar(O::CrearHeroe(OrdenCrearHeroe { display_name: format!("Bot {n}"), campamento_id: elegido.clone(), ..Default::default() })).await?;
            let heroe = r.creadas.iter().find(|c| c.entidad == TipoEntidad::Heroe as i32).map(|c| c.id.clone());
            let heroe = heroe.ok_or_else(|| Fallo::Registro(format!("crear_heroe: {r:?}")))?;
            Ok::<_, Fallo>((p, heroe, elegido))
        };
        match nacer.await {
            Ok((p, heroe_id, elegido)) => {
                campamento = Some(elegido);
                let perfil = match &l.perfil {
                    TipoPerfil::Amigos => Perfil::Amigos { lider: creados.first().map_or(heroe_id.clone(), |(b, _)| b.heroe_id.clone()) },
                    TipoPerfil::Solitario => Perfil::Solitario,
                    TipoPerfil::Tardio => Perfil::Tardio,
                    TipoPerfil::Refuerzo(f) => Perfil::Refuerzo { faccion: f.clone() },
                };
                let b = BotRegistrado { cuenta: cuenta.clone(), heroe_id, perfil };
                registro.bots.push(b.clone());
                if let Err(f) = registro.guardar(&cfg.registro) {
                    eprintln!("bots: {f:?}");
                }
                creados.push((b, p));
            }
            Err(f) => eprintln!("bots: no nació {}: {f:?}", cuenta.nick),
        }
    }
    creados
}

/// La vida de un bot: se conecta en sus horas, piensa a su ritmo o cuando un hecho lo nombra, y atiende su sesión mientras tanto.
async fn jugar<C: Cerebro>(
    cfg: Arc<Config>,
    b: BotRegistrado,
    puerto: Option<Puerto>,
    cerebro: Arc<C>,
    pizarras: Pizarras<C>,
    reloj: RelojCompartido,
    refuerzos: Refuerzos,
    mut parar: watch::Receiver<bool>,
) -> Result<(), Fallo> {
    // Uno recién nacido trae la conexión en la que creó su héroe (su `Bienvenida` aún es la de antes); uno del registro vuelve a entrar, y su héroe tiene que seguir ahí.
    let mut puerto = match puerto {
        Some(p) => p,
        None => {
            let p = Puerto::entrar(&cfg.servidor, b.cuenta.clone()).await?;
            if p.bienvenida.heroe_id.as_deref() != Some(b.heroe_id.as_str()) {
                return Err(Fallo::Registro(format!("{} ya no tiene el héroe {} (¿otra partida?)", b.cuenta.nick, b.heroe_id)));
            }
            p
        }
    };
    let mut azar = Azar::new(cfg.semilla ^ hash(&b.cuenta.nick));
    let sesiones = if cfg.siempre { vec![(0, 24 * 60)] } else { llegadas::horario(&mut azar) };
    let ahora = || puerto::mundo_ms(&reloj.lock().unwrap());
    let desfase = (hash(&b.heroe_id) % cfg.cada_ms as u64) as i64;
    let mut proximo = ahora() - ahora().rem_euclid(cfg.cada_ms) + desfase;
    let (mut memoria, mut esperas, mut hechos, mut conectado) = (C::Memoria::default(), HashMap::new(), Vec::<EventoDominio>::new(), false);
    let pausa = || tokio::time::sleep(Duration::from_secs(5));
    while !*parar.borrow() {
        let t = ahora();
        if !llegadas::en_sesion(&sesiones, t) {
            if conectado {
                let _ = puerto.actuar(O::Desconectarse(OrdenDesconectarse { heroe_id: b.heroe_id.clone() })).await;
                puerto.cerrar().await;
                conectado = false;
            }
            let _ = tokio::time::timeout(Duration::from_secs(1), parar.changed()).await;
            continue;
        }
        if !conectado {
            if let Err(f) = puerto.actuar(O::Conectarse(OrdenConectarse { heroe_id: b.heroe_id.clone() })).await {
                eprintln!("bots: {} no se conecta: {f:?}", b.cuenta.nick);
                pausa().await;
                continue;
            }
            conectado = true;
        }
        let nombrado = hechos.iter().any(|h| h.heroes_ids.contains(&b.heroe_id));
        if t >= proximo || nombrado {
            while proximo <= t {
                proximo += cfg.cada_ms;
            }
            let mut ctx = Contexto::<C> {
                yo: &b.heroe_id,
                perfil: &b.perfil,
                puerto: &mut puerto,
                memoria: &mut memoria,
                azar: &mut azar,
                hechos: std::mem::take(&mut hechos),
                ahora_ms: t,
                esperas: &mut esperas,
                pizarras: &pizarras,
                refuerzos: &refuerzos,
            };
            if let Err(f) = cerebro.pensar(&mut ctx).await {
                eprintln!("bots: {} al pensar: {f:?}", b.cuenta.nick);
                pausa().await;
            }
            continue;
        }
        // Hasta su turno, atendiendo la sesión; como mucho 1 s, para ver el horario y si hay que parar.
        let (r, _) = reloj.lock().unwrap().clone();
        let real = if r.pausado || r.factor_milesimas == 0 { 1000 } else { (proximo - t) * 1000 / r.factor_milesimas as i64 };
        if let Err(f) = puerto.atender(Duration::from_millis(real.clamp(1, 1000) as u64)).await {
            eprintln!("bots: {}: {f:?}", b.cuenta.nick);
            pausa().await;
        }
        hechos.extend(puerto.hechos().into_iter().map(|(_, h)| h));
    }
    if conectado {
        let _ = puerto.actuar(O::Desconectarse(OrdenDesconectarse { heroe_id: b.heroe_id.clone() })).await;
    }
    puerto.cerrar().await;
    Ok(())
}

fn ms_epoca() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
}

fn clave_nueva(serie: &str) -> String {
    static CUENTAS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = CUENTAS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut a = Azar::new(ms_epoca() ^ hash(serie) ^ n.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    format!("{:016x}{:016x}", a.siguiente(), a.siguiente())
}
