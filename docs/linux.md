# Linux (x86-64)

> Aviso: proyecto educativo, sin garantía ni responsabilidad del autor, y contra los ToS de Discord. Lee el
> [aviso completo](../README.md).

Micro **estéreo real a 510 kbps** + booster de ganancia para el **Discord Phoenix oficial en Linux**, mediante un hook
`LD_PRELOAD` en `libdiscord_media_core.so`. No parchea binarios ni usa lanzadores de terceros: solo envuelve el script de
arranque de 58 bytes de Discord (`phoenix-*/Discord`; se guarda el original y `uninstall` lo restaura).
Probado por el mantenedor en x86-64 con PipeWire: Debian 13 (Discord Phoenix `2.0.101321`) y CachyOS (`2.0.102204`). Como localiza los puntos por estructura
y no por direcciones, tiene opciones de seguir funcionando tras actualizaciones; `phoenix-stereo check` lo dice al momento.

## Inicio rápido

```sh
./linux/install.sh    # compila, comprueba tu build de Discord, envuelve su arranque y activa el vigilante
```

Tras instalar, **cualquier forma de abrir Discord sale parcheada**: menú, autoarranque, enlaces `discord://` y el
relanzado tras una actualización (todas acaban en el script `phoenix-*/Discord`, que ahora precarga el hook). Cuando Discord
instala una versión nueva, el vigilante envuelve también su script (y avisa). Si Discord ya está abierto (también en la bandeja),
ejecuta una vez `phoenix-stereo launch --restart`. `phoenix-stereo launch` (o `phoenix-stereo` a secas) arranca Discord **en segundo plano** y devuelve el terminal al instante
(su salida va a `~/.local/state/phoenix-stereo/discord.log`; `--foreground` la deja en el terminal). `install` también crea el comando
`~/.local/bin/phoenix-stereo` y la entrada de aplicación «Discord Phoenix (Stereo)», que aparece al buscar en el menú de aplicaciones.
En Discord: Voz y vídeo → Perfil de entrada *Personalizado*, supresión de ruido / cancelación de eco / AGC desactivados.

## Saber si el parche está activo

| | |
|---|---|
| `phoenix-stereo check` | una línea + código de salida: `PATCHED`, `NOT PATCHED` (Discord arrancado sin el hook, o hook inactivo), `READY` o `INCOMPATIBLE` (una actualización de Discord cambió el motor) |
| vigilante (autoarranque tras `install`) | notificación de escritorio cuando el parche se pierde o se rompe, y otra cuando vuelve (el problema debe durar 15 s) |
| `phoenix-stereo launch` | no abre en silencio una segunda ventana sin estéreo: avisa si Discord corre sin parche |
| `phoenix-stereo status` | lo mismo con detalle en vivo: canales de captura, tamaño de paquete, veredicto TRUE STEREO / DUAL-MONO |

El hook es **todo o nada**: si alguno de los 8 puntos no se resuelve exactamente una vez, lo registra
(`~/.local/state/phoenix-stereo/phoenix_stereo.log`) y deja Discord intacto. Tras actualizar Discord, usa `check`.

## Otros comandos

```sh
phoenix-stereo verify         # offline: resuelve los 8 puntos y comprueba los prólogos, no toca nada
phoenix-stereo gain +6        # ganancia -12..+30 dB, en vivo
phoenix-stereo set cbr=false  # cualquier clave de config, en vivo (~/.config/phoenix-stereo/phoenix_stereo.ini)
phoenix-stereo uninstall      # restaura el script original de Discord y quita menú, vigilante y copias (config y logs se conservan)
```

* **Micro mono = dual-mono.** Obtienes la calidad (510 kbps, 20 kHz, sin cortes de silencio) pero no anchura;
  estéreo real necesita una fuente de 2 canales (dos micros, línea, instrumento). `status` lo indica.
* `PHOENIX_STEREO_DISABLE=1` desactiva el hook. No hay comprobación de actualizaciones ni interruptor remoto.
* Solo probado en x86-64 con PipeWire, Discord Phoenix `2.0.101321` y `2.0.102204`.

## Cómo funciona

`linux/core` (lectura de ELF, resolvedor estructural, rutas) · `linux/hook` (`libphoenix_stereo_hook.so`) ·
`linux/cli` (`phoenix-stereo`) · `shared/` (opus, decodificador de prólogos, config) · `linux/analysis` (notas del mapeo y scripts de
análisis con capstone) · `linux/tests/opus_harness.py` (ejercita los detours sobre la libopus real).
Los 8 puntos (OpusEncoder::new, opus_encoder_create/ctl, opus_encode_float, Conn::set_codecs,
VoiceProcessingStage::configure, AudioProcessing::process_capture y el consumidor del formato de captura) se localizan
por constantes, offsets de structs y grafo de llamadas, nunca por direcciones fijas: ver [`linux/analysis/NOTES.md`](../linux/analysis/NOTES.md).
Tests: `cargo test --release`.
