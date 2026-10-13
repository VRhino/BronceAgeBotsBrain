use contrato::v1::{mensaje_de_cliente::Cuerpo, Hola, MensajeDeCliente, TipoCliente};

fn main() {
    let hola = MensajeDeCliente {
        cuerpo: Some(Cuerpo::Hola(Hola {
            version_protocolo: 1,
            cliente: TipoCliente::ClienteBot as i32,
            ..Default::default()
        })),
    };
    println!("bots: contrato 05 enlazado, {hola:?}");
}
