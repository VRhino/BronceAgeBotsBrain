//! El campamento parcial (motor 7b74960, contrato 0.49): el puerto guarda lo que llega con `contrato::almacen`, que aplica la máscara del `CampamentoMercenarios` en `CAMPAMENTO` y en
//! `VISTA`. Sin servidor: los mensajes, a mano.

use contrato::almacen::Almacen;
use contrato::v1::{self as pb, entidad::Cuerpo, mensaje_de_servidor as ms, AmbitoTipo, TipoCambio, TipoEntidad};

fn campamento(version: u64, trigo: i64) -> pb::CampamentoMercenarios {
    pb::CampamentoMercenarios {
        id: "camp-3".into(),
        version,
        edificios: vec!["taberna".into()],
        tablon: vec![pb::OfertaMercenario { heroe_id: "heroe-7".into(), ..Default::default() }],
        mercado: Some(pb::Cantidades { por_id: [("trigo".to_owned(), trigo)].into() }),
        ..Default::default()
    }
}

#[test]
fn el_campamento_parcial_se_aplica_en_campamento_y_en_vista() {
    for (tipo, id) in [(AmbitoTipo::AmbitoCampamento, "camp-3"), (AmbitoTipo::AmbitoVista, "f-1")] {
        let ambito = Some(pb::Ambito { tipo: tipo as i32, id: id.into() });
        let mut a = Almacen::default();
        a.aplicar(&ms::Cuerpo::Foto(pb::Foto { ambito: ambito.clone(), version: 5, entidades: vec![pb::Entidad { cuerpo: Some(Cuerpo::CampamentoMercenarios(campamento(5, 10))) }], niebla: None }));
        let parcial = pb::CampamentoMercenarios { id: "camp-3".into(), version: 6, mercado: Some(pb::Cantidades { por_id: [("trigo".to_owned(), 7)].into() }), ..Default::default() };
        let cambio = pb::Cambio {
            tipo: TipoCambio::CambioActualiza as i32,
            entidad: TipoEntidad::CampamentoMercenarios as i32,
            id: "camp-3".into(),
            datos: Some(pb::Entidad { cuerpo: Some(Cuerpo::CampamentoMercenarios(parcial)) }),
            reemplaza: false,
            campos: vec!["version".into(), "mercado".into()],
            ..Default::default()
        };
        a.aplicar(&ms::Cuerpo::Delta(pb::Delta { ambito, desde: 5, hasta: 6, cambios: vec![cambio], ..Default::default() }));
        let k = format!("{}:{id}", tipo.as_str_name().trim_start_matches("AMBITO_"));
        let tiene = a.ambitos[&k].entidades.values().find_map(|c| if let Cuerpo::CampamentoMercenarios(x) = c { Some(x.clone()) } else { None }).expect("el campamento");
        assert_eq!(tiene, campamento(6, 7), "en {k}: solo cambian la versión y el mercado; el tablón y los edificios siguen");
    }
}
