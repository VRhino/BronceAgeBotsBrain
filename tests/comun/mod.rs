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
        .env("ADMINISTRADORES", "admin")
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


/// Pone el reloj de mundo a `factor` × tiempo real, con la cuenta de administración `admin`.
#[allow(dead_code)]
pub async fn acelerar(dir: &str, factor: i64) {
    use bronce_age_bots_brain::{acceso, Credenciales, Puerto};
    use contrato::v1::{orden::Cuerpo as O, OrdenControlarReloj, Resultado, TipoCliente};
    let c = Credenciales { nick: "admin".into(), clave: "clave de admin".into() };
    let _ = acceso::registrar(dir, &c, "").await;
    let mut p = Puerto::entrar_como(dir, c, TipoCliente::ClienteAdminWeb).await.expect("entrar como administración");
    let r = p.actuar(O::ControlarReloj(OrdenControlarReloj { accion: "fijar_factor".into(), factor_milesimas: Some(factor * 1000), hasta_ms: None })).await.unwrap();
    assert_eq!(r.resultado, Resultado::OrdenAceptada as i32, "{r:?}");
    p.cerrar().await;
}
