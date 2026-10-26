# BronceAgeBotsBrain

Bots de BronzeAge en Rust: servicio aparte que usa el contrato 05 como un jugador, sin privilegios.

Contrato: `proto/bronzeage/v1/` en BronzeAgeFase0 (D8). Plan: `Consideraciones/Reconstruccion_Definicion.md` de ese repo.

## El puerto (7C)

`Puerto` (`src/puerto.rs`) es lo único que un cerebro conoce del mundo: `observar()` (sus ámbitos con niebla, en el `Almacen` del contrato) y `actuar(orden)` (respuesta causal). Un solo adaptador: el WebSocket del contrato 05 como `CLIENTE_BOT`, con alta y login por `src/acceso.rs`. Ante un corte, un hueco de secuencia o un token caducado reconecta con lo que conserva y reenvía la orden con el mismo `peticion_id`.

Prueba contra el servidor real (se omite si falta el binario o el artefacto de mundo):

```sh
cargo build --release -p servicio --manifest-path ../BronzeAgeFase0/Cargo.toml
BRONZEAGE_MUNDO=<carpeta con mundo-*.bin> cargo test
```
