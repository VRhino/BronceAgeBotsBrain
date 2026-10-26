//! El servicio de acceso del servidor (`Docs/Coordinacion/08_Consumo_del_Contrato.md` del motor, «El servidor y el acceso»): alta y login por HTTP/1.1 en el mismo puerto que el
//! WebSocket. El servidor contesta y cierra, así que basta un `POST` a mano.

use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

use crate::Fallo;

/// Con lo que entra una cuenta: el nick (el servidor lo recorta y pasa a minúsculas) y la clave.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Credenciales {
    pub nick: String,
    pub clave: String,
}

async fn post(dir: &str, ruta: &str, v: Value) -> Result<(u16, Value), Fallo> {
    let red = |e: std::io::Error| Fallo::Red(format!("{ruta}: {e}"));
    let mut tcp = TcpStream::connect(dir).await.map_err(red)?;
    let cuerpo = v.to_string();
    let p = format!("POST {ruta} HTTP/1.1\r\nHost: {dir}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{cuerpo}", cuerpo.len());
    tcp.write_all(p.as_bytes()).await.map_err(red)?;
    let mut r = String::new();
    tcp.read_to_string(&mut r).await.map_err(red)?;
    let (cabecera, cuerpo) = r.split_once("\r\n\r\n").ok_or_else(|| Fallo::Red(format!("{ruta}: respuesta sin cabecera")))?;
    let estado = cabecera.split(' ').nth(1).and_then(|s| s.parse().ok()).ok_or_else(|| Fallo::Red(format!("{ruta}: estado ilegible")))?;
    Ok((estado, serde_json::from_str(cuerpo).unwrap_or(Value::Null)))
}

fn rechazo(estado: u16, r: &Value) -> Fallo {
    Fallo::Acceso { estado, codigo: r["error"].as_str().unwrap_or("").into() }
}

/// Un `GET` del mismo servidor (el artefacto de mundo): el cuerpo, o el estado si no es 200.
pub(crate) async fn get(dir: &str, ruta: &str) -> Result<Vec<u8>, Fallo> {
    let red = |e: std::io::Error| Fallo::Red(format!("{ruta}: {e}"));
    let mut tcp = TcpStream::connect(dir).await.map_err(red)?;
    tcp.write_all(format!("GET {ruta} HTTP/1.1\r\nHost: {dir}\r\nConnection: close\r\n\r\n").as_bytes()).await.map_err(red)?;
    let mut r = Vec::new();
    tcp.read_to_end(&mut r).await.map_err(red)?;
    let fin = r.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| Fallo::Red(format!("{ruta}: respuesta sin cabecera")))?;
    let estado: u16 = String::from_utf8_lossy(&r[..fin]).split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    if estado != 200 {
        return Err(Fallo::Acceso { estado, codigo: ruta.into() });
    }
    Ok(r.split_off(fin + 4))
}

/// `POST /v1/registro`. Con el código de bots la cuenta nace de bot. Un nick ya dado es `Fallo::Acceso{409, nick_repetido}`.
pub async fn registrar(dir: &str, c: &Credenciales, codigo: &str) -> Result<(), Fallo> {
    let (estado, r) = post(dir, "/v1/registro", json!({ "nick": c.nick, "clave": c.clave, "codigo": codigo })).await?;
    if estado != 201 {
        return Err(rechazo(estado, &r));
    }
    if r["bot"].as_bool() != Some(true) {
        return Err(Fallo::Acceso { estado, codigo: "no_es_bot".into() });
    }
    Ok(())
}

/// `POST /v1/sesiones`: un token nuevo (dura 12 h).
pub async fn iniciar_sesion(dir: &str, c: &Credenciales) -> Result<String, Fallo> {
    let (estado, r) = post(dir, "/v1/sesiones", json!({ "nick": c.nick, "clave": c.clave })).await?;
    match r["token"].as_str() {
        Some(t) if estado == 200 => Ok(t.into()),
        _ => Err(rechazo(estado, &r)),
    }
}
