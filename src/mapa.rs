//! El mapa público: el artefacto de mundo (contrato 06) que cualquier cliente baja de `Bienvenida.mundo.url_artefacto`. Se baja una vez por proceso y lo comparten todos los bots.
//! Rasters por filas, fila 0 al norte, celda de 4000 milésimas; `transitable` en bits, LSB primero (`crates/mundo/src/lib.rs` del motor).

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use contrato::v1::{ArtefactoDeMundo, ClaseTerreno, Punto, Raster};
use prost::Message as _;

use crate::{acceso, Fallo, Puerto};

fn capa(r: &Option<Raster>) -> Result<(Vec<u8>, &Raster), Fallo> {
    let r = r.as_ref().ok_or_else(|| Fallo::Red("artefacto sin capa".into()))?;
    let datos = if r.zstd { zstd::stream::decode_all(r.datos.as_slice()).map_err(|e| Fallo::Red(format!("capa: {e}")))? } else { r.datos.clone() };
    Ok((datos, r))
}

pub struct Mapa {
    columnas: usize,
    filas: usize,
    celda: i64,
    terreno: Vec<u8>,
    transitable: Vec<u8>,
    /// Los campamentos de mercenarios: no se funda cerca de ellos.
    pub campamentos: Vec<Punto>,
}

impl Mapa {
    pub fn desde_bytes(bytes: &[u8]) -> Result<Self, Fallo> {
        let a = ArtefactoDeMundo::decode(bytes).map_err(|e| Fallo::Red(format!("artefacto de mundo: {e}")))?;
        let (terreno, r) = capa(&a.terreno)?;
        let (transitable, _) = capa(&a.transitable)?;
        Ok(Self {
            columnas: r.columnas as usize,
            filas: r.filas as usize,
            celda: r.tamano_celda.max(1) as i64,
            terreno,
            transitable,
            campamentos: a.campamentos.iter().filter_map(|c| c.posicion.clone()).collect(),
        })
    }

    fn indice(&self, p: &Punto) -> Option<usize> {
        if p.x < 0 || p.y < 0 {
            return None;
        }
        let (c, f) = ((p.x / self.celda) as usize, (p.y / self.celda) as usize);
        (c < self.columnas && f < self.filas).then_some(f * self.columnas + c)
    }

    pub fn terreno(&self, p: &Punto) -> Option<ClaseTerreno> {
        ClaseTerreno::try_from(*self.terreno.get(self.indice(p)?)? as i32).ok()
    }

    pub fn transitable(&self, p: &Punto) -> bool {
        self.indice(p).is_some_and(|i| self.transitable.get(i >> 3).is_some_and(|b| b >> (i & 7) & 1 == 1))
    }

    /// Se puede fundar aquí, según lo que se sabe: tierra firme que se pisa, a `exclusion` de los campamentos y a `separacion` de las `plazas` que conoce (Doc 1.2; `fundacion.*`).
    pub fn fundable(&self, p: &Punto, plazas: &[Punto], separacion: i64, exclusion: i64) -> bool {
        let lejos = |q: &Punto, d: i64| ((p.x - q.x) as f64).hypot((p.y - q.y) as f64) >= d as f64;
        matches!(self.terreno(p), Some(ClaseTerreno::TerrenoLlano | ClaseTerreno::TerrenoColina | ClaseTerreno::TerrenoCosta))
            && self.transitable(p)
            && self.campamentos.iter().all(|c| lejos(c, exclusion))
            && plazas.iter().all(|q| lejos(q, separacion))
    }
}

/// El mapa del mundo de `puerto`: se baja la primera vez y se guarda por hash.
pub async fn de(puerto: &Puerto) -> Result<Arc<Mapa>, Fallo> {
    static MAPAS: Mutex<Option<HashMap<String, Arc<Mapa>>>> = Mutex::new(None);
    let info = puerto.bienvenida.mundo.clone().unwrap_or_default();
    if let Some(m) = MAPAS.lock().unwrap().get_or_insert_with(HashMap::new).get(&info.hash) {
        return Ok(m.clone());
    }
    // ponytail: dos bots que lo piden a la vez lo bajan los dos; un candado por hash si pesa.
    let m = Arc::new(Mapa::desde_bytes(&acceso::get(puerto.servidor(), &info.url_artefacto).await?)?);
    MAPAS.lock().unwrap().get_or_insert_with(HashMap::new).insert(info.hash, m.clone());
    Ok(m)
}
