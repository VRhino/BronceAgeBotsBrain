//! Las cifras de las reglas: el archivo común de datos de juego que sirve el motor (`Bienvenida.mundo.url_datos_de_juego`, `GET /v1/datos`; `08_Consumo_del_Contrato.md`). Son las
//! mismas con las que juega el núcleo. Se baja una vez por versión y lo comparten todos los bots; aquí, solo lo que usan los cerebros, en milésimas.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use serde_json::Value;

use crate::{acceso, Fallo, Puerto};

pub struct Tropa {
    pub id: String,
    /// El edificio que la recluta (`centroUrbano`, `barracon`...).
    pub edificio: String,
    pub escalon: u32,
    /// El nivel que tiene que tener su edificio (`nivelRequerido`).
    pub nivel_edificio: u32,
    /// La tecnología que la desbloquea.
    pub tecnologia: Option<String>,
}

/// Lo que pide subir a un nivel (`NIVEL_ASENTAMIENTO.requisitos`).
pub struct Requisito {
    /// Los pesants que hacen falta, en milésimas.
    pub pesants: i64,
    /// Los edificios que cuentan; con `minimo`, basta con tantos distintos de la lista (si no, todos).
    pub edificios: Vec<String>,
    pub minimo: Option<usize>,
    /// Los que tienen que estar a un nivel (`edificiosConNivel`: la Granja a 2 para subir al nivel 2).
    pub con_nivel: Vec<(String, u32)>,
}

pub struct Datos {
    /// El coste de la Caravana de Fundación desde un campamento, y desde una plaza, por recurso.
    pub costo_refundacion: Vec<(String, i64)>,
    pub costo_caravana_fundacion: Vec<(String, i64)>,
    /// El poder de un soldado de cada tropa (`poderBase`).
    pub poder: HashMap<String, u32>,
    /// El catálogo de tropas reclutables.
    pub tropas: Vec<Tropa>,
    /// Lo que suma cada héroe al poder de su bando (`Combate.MILITAR.poderPorHeroe`).
    pub poder_por_heroe: u32,
    /// La velocidad de cada tropa, en unidades por minuto.
    pub velocidad: HashMap<String, f64>,
    /// Lo que consume una columna en marcha frente a parada (`factorConsumoEnMarcha / factorConsumoEstacionado`): los víveres que se ven bajar a la puerta, por esto, en marcha.
    pub marcha_sobre_parada: f64,
    pub radio_puerta: i64,
    pub radio_encuentro: i64,
    /// Desde dónde se inspecciona.
    pub radio_inspeccion: i64,
    /// El anillo de bandidos de un campamento.
    pub anillo: (i64, i64),
    pub separacion_plazas: i64,
    pub exclusion_campamento: i64,
    /// Desde qué densidad de bosque (0-255 de la capa del artefacto) no se funda (`fundacion.bosque_denso`).
    pub bosque_denso: u8,
    /// La zona con la que nace una plaza y la que alcanza en el nivel 1.
    pub radio_inicial: i64,
    pub techo_nivel_1: i64,
    /// El nivel de plaza que pide cada edificio para construirlo (`requisitoNivelAsentamientoConstruccion`; sin él, 1).
    pub nivel_para_construir: HashMap<String, u32>,
    /// Los cultivos de aldea con el nivel que alguna plaza de la Facción ha de haber alcanzado para marcarlos (`PUEBLOS_EXTRACTORES.aldea.cultivos`).
    pub cultivos: Vec<(String, u32)>,
    /// La fertilidad mínima de una aldea, de 0 a 255 como los rásteres.
    pub fertilidad_minima: u8,
    /// La separación mínima de una aldea a otro pueblo o a una plaza, en milésimas.
    pub separacion_aldea: i64,
    /// Lo que pide subir a cada nivel.
    pub requisitos: HashMap<u32, Requisito>,
    /// Pueblos extractores: el nivel de la madre que pide y cuántos admite por nivel.
    pub pueblos_nivel_madre: u32,
    pub pueblos_por_nivel: HashMap<u32, usize>,
    /// Avanzadas: el nivel de la madre para la primera (la atalaya) y cuántas admite por nivel de la madre.
    pub avanzada_nivel_madre: u32,
    pub avanzadas_por_nivel: usize,
}

impl Datos {
    pub fn desde_json(v: &Value) -> Result<Self, Fallo> {
        let falta = |que: &str| Fallo::Registro(format!("datos de juego sin {que}"));
        let d = &v["documentos"];
        // Los documentos van en unidades del juego; las distancias, a milésimas.
        let mil = |x: &Value, que: &str| x.as_f64().map(|f| (f * 1000.0).round() as i64).ok_or_else(|| falta(que));
        let costo_refundacion = v["derivados"]["costo_refundacion"].as_object().ok_or_else(|| falta("costo_refundacion"))?.iter().filter_map(|(r, n)| Some((r.clone(), n.as_i64()?))).collect();
        let costo_caravana_fundacion =
            v["derivados"]["costo_caravana_fundacion"].as_object().ok_or_else(|| falta("costo_caravana_fundacion"))?.iter().filter_map(|(r, n)| Some((r.clone(), n.as_i64()?))).collect();
        let catalogo = d["Heroe_Y_Tropa"]["TROPAS_RECLUTABLES"].as_array().ok_or_else(|| falta("TROPAS_RECLUTABLES"))?;
        let poder = catalogo.iter().filter_map(|t| Some((t["id"].as_str()?.to_string(), t["poderBase"].as_u64()? as u32))).collect();
        let velocidad = catalogo.iter().filter_map(|t| Some((t["id"].as_str()?.to_string(), t["velocidad"].as_f64()?))).collect();
        let logistica = &d["Movimiento_Ejercitos"]["LOGISTICA"];
        let marcha_sobre_parada = logistica["factorConsumoEnMarcha"].as_f64().unwrap_or(1.0) / logistica["factorConsumoEstacionado"].as_f64().filter(|f| *f > 0.0).unwrap_or(1.0);
        let tropas = catalogo
            .iter()
            .filter_map(|t| {
                Some(Tropa {
                    id: t["id"].as_str()?.into(),
                    edificio: t["edificio"].as_str()?.into(),
                    escalon: t["escalon"].as_u64()? as u32,
                    nivel_edificio: t["nivelRequerido"].as_u64().unwrap_or(1) as u32,
                    tecnologia: t["tecnologia"].as_str().map(String::from),
                })
            })
            .collect();
        let eco = &d["Economia_Construccion"];
        let nivel_para_construir = eco["EDIFICIO_CATALOGO"]
            .as_object()
            .ok_or_else(|| falta("EDIFICIO_CATALOGO"))?
            .iter()
            .map(|(t, e)| (t.clone(), e["requisitoNivelAsentamientoConstruccion"].as_u64().unwrap_or(1) as u32))
            .collect();
        let requisitos = eco["NIVEL_ASENTAMIENTO"]["requisitos"]
            .as_object()
            .ok_or_else(|| falta("NIVEL_ASENTAMIENTO"))?
            .iter()
            .filter_map(|(n, r)| {
                let edificios = r["edificios"].as_array()?.iter().filter_map(|e| e.as_str().map(String::from)).collect();
                let con_nivel = r["edificiosConNivel"].as_object().into_iter().flatten().filter_map(|(t, n)| Some((t.clone(), n.as_u64()? as u32))).collect();
                let requisito = Requisito { pesants: r["pesants"].as_i64()? * 1000, edificios, minimo: r["edificiosMinimo"].as_u64().map(|m| m as usize), con_nivel };
                Some((n.parse().ok()?, requisito))
            })
            .collect();
        let pueblos = &eco["PUEBLOS_EXTRACTORES"];
        let pueblos_por_nivel = pueblos["cupoPorNivel"].as_object().into_iter().flatten().filter_map(|(n, c)| Some((n.parse().ok()?, c.as_u64()? as usize))).collect();
        let aldea = &pueblos["aldea"];
        let mut cultivos: Vec<(String, u32)> = aldea["cultivos"].as_object().into_iter().flatten().filter_map(|(c, x)| Some((c.clone(), x["nivelMadre"].as_u64()? as u32))).collect();
        cultivos.sort_by_key(|(c, n)| (*n, c.clone()));
        let fertilidad_minima = (aldea["fertilidadMinima"].as_f64().unwrap_or(0.3) * 255.0).ceil() as u8;
        let separacion_aldea = (aldea["separacionMinima"].as_f64().unwrap_or(3.0) * 1000.0) as i64;
        let avanzadas = &eco["AVANZADAS"];
        let anillo = &d["Generacion_Del_Mundo"]["CAMPAMENTOS_BANDIDOS"]["anillo"];
        let territorio = &v["reglas"]["territorio"];
        Ok(Self {
            costo_refundacion,
            costo_caravana_fundacion,
            poder,
            tropas,
            poder_por_heroe: d["Combate"]["MILITAR"]["poderPorHeroe"].as_u64().unwrap_or(0) as u32,
            velocidad,
            marcha_sobre_parada,
            radio_puerta: mil(&d["Movimiento_Ejercitos"]["MOVIMIENTO"]["radioPuerta"], "radioPuerta")?,
            radio_encuentro: mil(&d["Movimiento_Ejercitos"]["LOGISTICA"]["radioEncuentro"], "radioEncuentro")?,
            radio_inspeccion: mil(&d["Movimiento_Ejercitos"]["MOVIMIENTO"]["radioInspeccion"], "radioInspeccion")?,
            anillo: (mil(&anillo["radioMin"], "anillo")?, mil(&anillo["radioMax"], "anillo")?),
            separacion_plazas: territorio["separacion_plazas"].as_i64().ok_or_else(|| falta("separacion_plazas"))?,
            exclusion_campamento: territorio["exclusion_campamento"].as_i64().ok_or_else(|| falta("exclusion_campamento"))?,
            bosque_denso: (eco["FUNDACION"]["densidadBosqueMaximaParaFundar"].as_f64().unwrap_or(1.0) * 255.0).ceil().min(255.0) as u8,
            radio_inicial: territorio["radio_inicial"].as_i64().ok_or_else(|| falta("radio_inicial"))?,
            techo_nivel_1: territorio["techos"][0].as_i64().ok_or_else(|| falta("techos"))?,
            nivel_para_construir,
            cultivos,
            fertilidad_minima,
            separacion_aldea,
            requisitos,
            pueblos_nivel_madre: pueblos["nivelMadreMinimo"]["extractor"].as_u64().unwrap_or(1) as u32,
            pueblos_por_nivel,
            avanzada_nivel_madre: avanzadas["nivelMadre"]["atalaya"].as_u64().unwrap_or(2) as u32,
            avanzadas_por_nivel: avanzadas["cupoPorNivelDeLaMadre"].as_u64().unwrap_or(1) as usize,
        })
    }

    /// El poder de una escuadra: sus soldados por el poder de su tropa.
    pub fn poder_de(&self, e: &contrato::v1::Escuadron) -> u32 {
        e.cantidad * self.poder.get(&e.tropa_id).copied().unwrap_or(0)
    }
}

/// Los datos de juego del servidor de `puerto`: se bajan la primera vez y se guardan por versión.
pub async fn de(puerto: &Puerto) -> Result<Arc<Datos>, Fallo> {
    static DATOS: Mutex<Option<HashMap<String, Arc<Datos>>>> = Mutex::new(None);
    let info = puerto.bienvenida.mundo.clone().unwrap_or_default();
    if let Some(d) = DATOS.lock().unwrap().get_or_insert_with(HashMap::new).get(&info.version_datos_de_juego) {
        return Ok(d.clone());
    }
    let ruta = if info.url_datos_de_juego.is_empty() { "/v1/datos".to_string() } else { info.url_datos_de_juego };
    let v: Value = serde_json::from_slice(&acceso::get(puerto.servidor(), &ruta).await?).map_err(|e| Fallo::Registro(format!("datos de juego: {e}")))?;
    let d = Arc::new(Datos::desde_json(&v)?);
    DATOS.lock().unwrap().get_or_insert_with(HashMap::new).insert(info.version_datos_de_juego, d.clone());
    Ok(d)
}
