//! Arranca el servidor real del motor para las pruebas. Necesita su binario (`cargo build --release -p servicio` en el motor; o `BRONZEAGE_SERVIDOR_BIN`) y un artefacto de mundo
//! (`BRONZEAGE_MUNDO`, por defecto `../BronzeAgeFase0/generador/salida/mundo`). Sin ellos, la prueba se omite.

use std::{path::PathBuf, process::Stdio, time::Duration};

fn existe(var: &str, defecto: &str) -> Option<PathBuf> {
    let p = std::env::var(var).map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(defecto));
    p.exists().then_some(p)
}

/// Arranca el servidor en un puerto libre con una carpeta de datos nueva y espera a que conteste.
pub async fn servidor(datos: &std::path::Path) -> Option<(tokio::process::Child, String)> {
    let bin = existe("BRONZEAGE_SERVIDOR_BIN", &format!("../BronzeAgeFase0/target/release/bronzeage-servidor{}", std::env::consts::EXE_SUFFIX))?;
    let mundo = existe("BRONZEAGE_MUNDO", "../BronzeAgeFase0/generador/salida/mundo")?;
    let dir = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
    let hijo = tokio::process::Command::new(bin)
        .env("BRONZEAGE_DIRECCION", &dir)
        .env("BRONZEAGE_MUNDO", mundo)
        .env("BRONZEAGE_DATOS", datos)
        .env("CODIGO_REGISTRO_BOTS", "bots")
        .stdout(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("arrancar el servidor");
    for _ in 0..600 {
        if tokio::net::TcpStream::connect(&dir).await.is_ok() {
            return Some((hijo, dir));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("el servidor no abrió {dir}");
}

