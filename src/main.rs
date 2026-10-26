//! El proceso de bots contra un servidor. Por entorno: `BOTS_SERVIDOR` (127.0.0.1:7878), `CODIGO_REGISTRO_BOTS`, `BOTS_REGISTRO` (bots-registro.json), `BOTS_TOTAL` (30),
//! `BOTS_DIAS_LLEGADA` (3), `BOTS_SEMILLA` (1), `BOTS_CADA_MS` (300000, de mundo) y `BOTS_HORARIO` (`por-semilla` o `siempre`). Ctrl+C los desconecta y para.

use bronce_age_bots_brain::{cerebro::Bot, runner::Config, Proceso};

#[tokio::main]
async fn main() -> Result<(), String> {
    let var = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.into());
    let num = |k: &str, d: &str| var(k, d).parse::<f64>().map_err(|e| format!("{k}: {e}"));
    let cfg = Config {
        servidor: var("BOTS_SERVIDOR", "127.0.0.1:7878"),
        codigo_bots: var("CODIGO_REGISTRO_BOTS", ""),
        registro: var("BOTS_REGISTRO", "bots-registro.json").into(),
        total: num("BOTS_TOTAL", "30")? as u32,
        dias_llegada: num("BOTS_DIAS_LLEGADA", "3")?,
        semilla: num("BOTS_SEMILLA", "1")? as u64,
        cada_ms: num("BOTS_CADA_MS", "300000")? as i64,
        siempre: var("BOTS_HORARIO", "por-semilla") == "siempre",
    };
    let p = Proceso::arrancar(cfg, Bot).await.map_err(|f| format!("arrancar: {f:?}"))?;
    println!("bots en marcha; Ctrl+C para parar");
    tokio::signal::ctrl_c().await.map_err(|e| e.to_string())?;
    p.parar().await.map_err(|f| format!("parar: {f:?}"))
}
