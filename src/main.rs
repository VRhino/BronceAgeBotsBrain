//! Un bot entra en el servidor y dice qué ve. `BOTS_SERVIDOR` (127.0.0.1:7878), `CODIGO_REGISTRO_BOTS`, `BOTS_NICK` (bot-prueba).

use bronce_age_bots_brain::{acceso, Credenciales, Fallo, Puerto};

#[tokio::main]
async fn main() -> Result<(), String> {
    let var = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.into());
    let dir = var("BOTS_SERVIDOR", "127.0.0.1:7878");
    let c = Credenciales { nick: var("BOTS_NICK", "bot-prueba"), clave: "clave de bot".into() };
    match acceso::registrar(&dir, &c, &var("CODIGO_REGISTRO_BOTS", "")).await {
        Ok(()) | Err(Fallo::Acceso { estado: 409, .. }) => {}
        Err(f) => return Err(format!("alta: {f:?}")),
    }
    let mut p = Puerto::entrar(&dir, c).await.map_err(|f| format!("entrar: {f:?}"))?;
    let b = &p.bienvenida;
    println!("héroe {:?}, Facción {:?}, {} campamentos para elegir", b.heroe_id, b.faccion_id, b.campamentos_para_elegir.len());
    for (k, a) in &p.observar().ambitos {
        println!("{k}: versión {}, {} entidades", a.version, a.entidades.len());
    }
    p.cerrar().await;
    Ok(())
}
