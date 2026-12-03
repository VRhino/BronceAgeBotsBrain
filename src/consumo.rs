//! Lo que gasta el servicio de bots, para dimensionar la máquina: CPU y RAM del proceso, tráfico del WebSocket de juego y del HTTP de acceso, conexiones. Una muestra cada
//! [`CADA`] durante 24 h, en memoria; el panel recibe la última, el pico y el percentil 95 de la última hora y del día, y una serie por minuto de la última hora.

use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        Mutex,
    },
    time::{Duration, Instant},
};

use serde::Serialize;
use serde_json::{json, Value};

/// Cada cuánto se toma una muestra.
pub const CADA: Duration = Duration::from_secs(10);
/// Las muestras que se guardan: 24 h.
const MUESTRAS_DIA: usize = 24 * 3600 / 10;
/// Las de una hora.
const MUESTRAS_HORA: usize = 3600 / 10;

static WS_BYTES_TX: AtomicU64 = AtomicU64::new(0);
static WS_BYTES_RX: AtomicU64 = AtomicU64::new(0);
static WS_MSGS_TX: AtomicU64 = AtomicU64::new(0);
static WS_MSGS_RX: AtomicU64 = AtomicU64::new(0);
static HTTP_BYTES_TX: AtomicU64 = AtomicU64::new(0);
static HTTP_BYTES_RX: AtomicU64 = AtomicU64::new(0);
static HTTP_PETICIONES: AtomicU64 = AtomicU64::new(0);

/// Lo que gasta un bot por su puerto, acumulado desde que entró.
#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeBot {
    pub bytes_enviados: u64,
    pub bytes_recibidos: u64,
    pub mensajes_enviados: u64,
    pub mensajes_recibidos: u64,
    /// Aproximación de su CPU: tiempo de pensar sin las esperas de red, más el de descomprimir y aplicar lo que llega. ms.
    pub cpu_ms: f64,
    /// Conexiones del WebSocket (la primera incluida).
    pub conexiones: u32,
    /// Cuándo empezó a contar (ms de época).
    pub desde: i64,
    /// Esperando a la red (para restarlo de pensar).
    #[serde(skip)]
    pub espera: Duration,
    /// Descomprimir y aplicar lo que llega.
    #[serde(skip)]
    pub proceso: Duration,
}

impl DeBot {
    pub fn enviado(&mut self, bytes: usize) {
        self.bytes_enviados += bytes as u64;
        self.mensajes_enviados += 1;
        WS_BYTES_TX.fetch_add(bytes as u64, Relaxed);
        WS_MSGS_TX.fetch_add(1, Relaxed);
    }

    pub fn recibido(&mut self, bytes: usize) {
        self.bytes_recibidos += bytes as u64;
        self.mensajes_recibidos += 1;
        WS_BYTES_RX.fetch_add(bytes as u64, Relaxed);
        WS_MSGS_RX.fetch_add(1, Relaxed);
    }
}

/// Una petición HTTP al servicio de acceso (login, alta, `/v1/datos`).
pub fn http(enviados: usize, recibidos: usize) {
    HTTP_BYTES_TX.fetch_add(enviados as u64, Relaxed);
    HTTP_BYTES_RX.fetch_add(recibidos as u64, Relaxed);
    HTTP_PETICIONES.fetch_add(1, Relaxed);
}

/// Una muestra. Los ritmos son por segundo, medios desde la anterior.
#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Muestra {
    /// ms de época.
    pub en: i64,
    /// % de un núcleo (pasa de 100 si usa varios).
    pub cpu: f64,
    /// Memoria residente, bytes.
    pub ram: f64,
    pub bytes_tx: f64,
    pub bytes_rx: f64,
    pub msgs_tx: f64,
    pub msgs_rx: f64,
    /// HTTP de acceso, en los dos sentidos.
    pub http_bytes: f64,
    pub sockets: f64,
    pub bots: f64,
    /// Registro de cuentas, libro y puntos de la partida en marcha, en disco (bytes).
    pub disco: f64,
    /// Lo que los bots recuerdan y comparten (memoria de cada bot y pizarras de las Facciones), serializado (bytes): una cota de lo que pesa en RAM y se guarda.
    pub memoria: f64,
}

/// Los campos numéricos de una [`Muestra`], con su nombre en el JSON.
const CAMPOS: [(&str, fn(&Muestra) -> f64); 11] = [
    ("cpu", |m| m.cpu),
    ("ram", |m| m.ram),
    ("bytesTx", |m| m.bytes_tx),
    ("bytesRx", |m| m.bytes_rx),
    ("msgsTx", |m| m.msgs_tx),
    ("msgsRx", |m| m.msgs_rx),
    ("httpBytes", |m| m.http_bytes),
    ("sockets", |m| m.sockets),
    ("bots", |m| m.bots),
    ("disco", |m| m.disco),
    ("memoria", |m| m.memoria),
];

struct Medidor {
    sistema: sysinfo::System,
    pid: Option<sysinfo::Pid>,
    /// Los contadores de la muestra anterior y cuándo.
    antes: ([u64; 6], Instant),
    muestras: VecDeque<Muestra>,
    ram_pico: f64,
    desde: i64,
}

static MEDIDOR: Mutex<Option<Medidor>> = Mutex::new(None);

fn contadores() -> [u64; 6] {
    [&WS_BYTES_TX, &WS_BYTES_RX, &WS_MSGS_TX, &WS_MSGS_RX, &HTTP_BYTES_TX, &HTTP_BYTES_RX].map(|c| c.load(Relaxed))
}

fn ahora() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Toma una muestra con los `sockets` abiertos y los `bots` del servicio. La primera solo arranca los contadores (la CPU necesita dos lecturas).
pub fn muestrear(sockets: usize, bots: usize, disco: u64, memoria: u64) {
    let mut g = MEDIDOR.lock().unwrap();
    let primera = g.is_none();
    let m = g.get_or_insert_with(|| Medidor {
        sistema: sysinfo::System::new(),
        pid: sysinfo::get_current_pid().ok(),
        antes: (contadores(), Instant::now()),
        muestras: VecDeque::new(),
        ram_pico: 0.0,
        desde: ahora(),
    });
    let (cpu, ram) = m.pid.map_or((0.0, 0.0), |pid| {
        m.sistema.refresh_processes_specifics(
            sysinfo::ProcessesToUpdate::Some(&[pid]),
            false,
            sysinfo::ProcessRefreshKind::nothing().with_cpu().with_memory(),
        );
        m.sistema.process(pid).map_or((0.0, 0.0), |p| (p.cpu_usage() as f64, p.memory() as f64))
    });
    if primera {
        return;
    }
    let ya = contadores();
    let s = m.antes.1.elapsed().as_secs_f64().max(0.001);
    let ritmo = |i: usize| (ya[i] - m.antes.0[i]) as f64 / s;
    let muestra = Muestra {
        en: ahora(),
        cpu,
        ram,
        bytes_tx: ritmo(0),
        bytes_rx: ritmo(1),
        msgs_tx: ritmo(2),
        msgs_rx: ritmo(3),
        http_bytes: ritmo(4) + ritmo(5),
        sockets: sockets as f64,
        bots: bots as f64,
        disco: disco as f64,
        memoria: memoria as f64,
    };
    m.antes = (ya, Instant::now());
    m.ram_pico = m.ram_pico.max(ram);
    m.muestras.push_back(muestra);
    if m.muestras.len() > MUESTRAS_DIA {
        m.muestras.pop_front();
    }
}

/// Máximo y percentil 95 de cada campo.
fn cifras<'a>(muestras: impl Iterator<Item = &'a Muestra> + Clone) -> Value {
    let mut max = serde_json::Map::new();
    let mut p95 = serde_json::Map::new();
    for (nombre, f) in CAMPOS {
        let mut v: Vec<f64> = muestras.clone().map(f).collect();
        v.sort_by(f64::total_cmp);
        max.insert(nombre.into(), json!(v.last().copied().unwrap_or(0.0)));
        p95.insert(nombre.into(), json!(v.get(((v.len() as f64 - 1.0) * 0.95).round() as usize).copied().unwrap_or(0.0)));
    }
    json!({"max": max, "p95": p95})
}

/// Los tramos de bots conectados en que se agrupa lo medido.
const TRAMOS: [f64; 13] = [1.0, 5.0, 10.0, 20.0, 30.0, 50.0, 75.0, 100.0, 150.0, 200.0, 300.0, 500.0, 1000.0];

/// Lo medido con cada tramo de bots conectados: cuántas muestras, y el p95 y el pico del servicio entero (no por bot).
fn por_escala(muestras: &VecDeque<Muestra>) -> Vec<Value> {
    let mut v = Vec::new();
    for (i, desde) in TRAMOS.iter().enumerate() {
        let hasta = TRAMOS.get(i + 1).copied().unwrap_or(f64::MAX);
        let m: Vec<&Muestra> = muestras.iter().filter(|m| m.sockets >= *desde && m.sockets < hasta).collect();
        if !m.is_empty() {
            let mut o = cifras(m.iter().copied());
            o["desde"] = json!(desde);
            o["hasta"] = json!(if hasta == f64::MAX { Value::Null } else { json!(hasta - 1.0) });
            o["muestras"] = json!(m.len());
            v.push(o);
        }
    }
    v
}

/// Ajuste por mínimos cuadrados de cada cifra frente a los bots conectados: `{campo: {base, porBot}}`. Solo con muestras de al menos dos cantidades distintas de bots.
fn ajuste(muestras: &VecDeque<Muestra>) -> Value {
    let con: Vec<&Muestra> = muestras.iter().filter(|m| m.sockets >= 1.0).collect();
    let n = con.len() as f64;
    let (mn, mx) = con.iter().fold((f64::MAX, 0.0f64), |(a, b), m| (a.min(m.sockets), b.max(m.sockets)));
    if con.len() < 6 || mx - mn < 1.0 {
        return Value::Null;
    }
    let mx_ = con.iter().map(|m| m.sockets).sum::<f64>() / n;
    let sxx: f64 = con.iter().map(|m| (m.sockets - mx_).powi(2)).sum();
    let mut o = serde_json::Map::new();
    for (nombre, f) in CAMPOS {
        let my = con.iter().map(|m| f(m)).sum::<f64>() / n;
        let pendiente = con.iter().map(|m| (m.sockets - mx_) * (f(m) - my)).sum::<f64>() / sxx;
        o.insert(nombre.into(), json!({"base": (my - pendiente * mx_).max(0.0), "porBot": pendiente.max(0.0)}));
    }
    json!({"desde": mn, "hasta": mx, "campos": o})
}

/// Lo que va en `estado.consumo`.
pub fn resumen() -> Value {
    let g = MEDIDOR.lock().unwrap();
    let Some(m) = g.as_ref() else { return Value::Null };
    let n = m.muestras.len();
    let hora = m.muestras.range(n.saturating_sub(MUESTRAS_HORA)..);
    // La última hora por minuto: el máximo de cada minuto.
    let hora_v: Vec<&Muestra> = hora.clone().collect();
    let serie: Vec<Value> = hora_v
        .chunks(6)
        .map(|c| {
            let mut p = serde_json::Map::new();
            p.insert("en".into(), json!(c[0].en));
            for (nombre, f) in CAMPOS {
                p.insert(nombre.into(), json!(c.iter().map(|x| f(x)).fold(0.0, f64::max)));
            }
            Value::Object(p)
        })
        .collect();
    let t = contadores();
    json!({
        "cadaS": CADA.as_secs(),
        "nucleos": std::thread::available_parallelism().map_or(1, |n| n.get()),
        "desde": m.desde,
        "muestras": n,
        "ahora": m.muestras.back(),
        "ramPico": m.ram_pico,
        "hora": cifras(hora),
        "dia": cifras(m.muestras.iter()),
        "serie": serie,
        "porEscala": por_escala(&m.muestras),
        "ajuste": ajuste(&m.muestras),
        "totales": {"bytesTx": t[0], "bytesRx": t[1], "msgsTx": t[2], "msgsRx": t[3], "httpBytesTx": t[4], "httpBytesRx": t[5], "httpPeticiones": HTTP_PETICIONES.load(Relaxed)},
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn el_pico_y_el_p95_salen_de_las_muestras() {
        let m: Vec<Muestra> = (1..=100).map(|i| Muestra { cpu: i as f64, ..Default::default() }).collect();
        let c = cifras(m.iter());
        assert_eq!(c["max"]["cpu"], 100.0);
        assert_eq!(c["p95"]["cpu"], 95.0);
        assert_eq!(cifras([].iter())["max"]["ram"], 0.0);
    }

    #[test]
    fn el_ajuste_saca_la_base_y_lo_que_cuesta_cada_bot() {
        let m: VecDeque<Muestra> = (1..=20).map(|i| Muestra { sockets: (i * 5) as f64, ram: 100.0 + 2.0 * (i * 5) as f64, ..Default::default() }).collect();
        let a = ajuste(&m);
        assert!((a["campos"]["ram"]["base"].as_f64().unwrap() - 100.0).abs() < 1e-6);
        assert!((a["campos"]["ram"]["porBot"].as_f64().unwrap() - 2.0).abs() < 1e-6);
        assert_eq!(por_escala(&m).len(), 7);
        assert!(ajuste(&VecDeque::new()).is_null());
    }

    #[test]
    fn la_segunda_muestra_lleva_el_proceso_y_los_ritmos() {
        muestrear(0, 0, 0, 0);
        DeBot::default().enviado(1000);
        muestrear(3, 5, 4096, 1000);
        let r = resumen();
        assert!(r["ahora"]["ram"].as_f64().unwrap() > 0.0);
        assert!(r["ahora"]["bytesTx"].as_f64().unwrap() > 0.0);
        assert_eq!(r["ahora"]["bots"], 5.0);
        assert_eq!(r["ahora"]["disco"], 4096.0);
        assert_eq!(r["serie"].as_array().unwrap().len(), 1);
    }
}
