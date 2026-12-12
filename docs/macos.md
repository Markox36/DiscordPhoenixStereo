# macOS (Apple Silicon)

> **Contribución de la comunidad ([@Luqueee](https://github.com/Luqueee), PR #1). El mantenedor no tiene un Mac y no la ha probado.**
> Proyecto educativo, sin garantía ni responsabilidad del autor, y contra los ToS de Discord. Lee el
> [aviso completo](../README.md).

A diferencia de Linux (hook en tiempo de ejecución que se adapta a cada build), en macOS se **parchea una copia** de la app:

| | |
|---|---|
| Plataforma | Apple Silicon (arm64) |
| Build soportada | **solo** Discord Phoenix `2.0.101321`; cualquier otra se rechaza sin tocarla |
| Qué hace | copia `Discord.app`, aplica 10 parches de bytes (con los bytes originales exactos), la firma de nuevo con tu identidad «Apple Development» del llavero |
| Qué no hace | no modifica la app instalada |
| Tras una actualización de Discord | hay que esperar a que se calculen los offsets de la nueva build (ver `macos/src/patches.rs`) |

Necesitas una identidad de firma «Apple Development» en tu llavero (por ejemplo la que crea Xcode) o pasar otra con `--identity`.

```sh
cargo build --release -p phoenix-stereo-macos
target/release/phoenix-stereo-macos verify "<Discord.app>/Contents/Frameworks/libdiscord_media_core.dylib"
target/release/phoenix-stereo-macos patch --app "<Discord.app>" --out ~/phoenix-stereo
```

Cierra el Discord oficial (Cmd+Q) y abre la copia con
`open -n ~/phoenix-stereo/Discord.app --args --multi-instance`. Los offsets y su
función están documentados en `macos/src/patches.rs`.

## Diagnóstico local en macOS (sin parche)

Con Rust, `mpv`, `ffmpeg` y dos dispositivos Patch Cable estéreo a 48 kHz,
sal de las llamadas y silencia todas las fuentes y monitores de ambos cables.
Deja activo Pass-Thru. En Discord oficial selecciona **Patch Cable 1** como
entrada y **Patch Cable 2** como salida. Activa la prueba de micrófono.

```sh
mkdir -p target
rustc --edition 2024 -O macos/tools/loopback_diagnostic.rs -o target/macos-stereo
target/macos-stereo baseline && target/macos-stereo return
```

La primera prueba mide la entrada virtual y la segunda el retorno de Discord.
Cada una reproduce 750 Hz a la izquierda y después 1500 Hz a la derecha.
`STEREO` exige más de 20 dB de separación en ambos sentidos. `SWAPPED` indica
canales cruzados; `NO SEPARATION`, niveles similares en ambos lados;
`PARTIAL`, fuga o un canal de salida ausente. Si falta un tono (`INCONCLUSIVE`),
revisa el enrutamiento y desactiva la supresión de ruido antes de repetir.
No se guarda audio. Esta prueba no modifica Discord ni verifica lo que recibe
otra cuenta por la red. Al terminar, detén la prueba y restaura la salida habitual.

Los patrones de los parches (qué hace cada uno) están documentados en [`macos/src/patches.rs`](../macos/src/patches.rs). El diagnóstico
es [`macos/tools/loopback_diagnostic.rs`](../macos/tools/loopback_diagnostic.rs): se compila con
`rustc --edition 2024 -O macos/tools/loopback_diagnostic.rs -o target/macos-stereo`.
