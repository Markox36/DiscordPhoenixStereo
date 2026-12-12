# DiscordPhoenixStereo

Micro **estéreo real a 510 kbps** (Opus, 20 kHz, sin cortes de silencio) + booster de ganancia para el **Discord Phoenix oficial**,
sin lanzadores de terceros. Escrito en Rust.

> ## ⚠️ Aviso / Disclaimer
> **ES:** Este proyecto se ha hecho **únicamente con fines de aprendizaje** (ingeniería inversa de un binario
> Rust/ELF, hooking en x86-64, estructura de libopus). **No está afiliado, respaldado ni patrocinado por Discord Inc.**
> Modificar el cliente de Discord **va contra sus Términos de Servicio** y puede acarrear la limitación o el cierre
> de tu cuenta. El software se ofrece **«tal cual», sin garantía de ningún tipo**. El autor **no se hace responsable**
> de ningún daño, pérdida, sanción o consecuencia derivada de su uso, de su modificación o de lo que terceros
> hagan con él. **Úsalo bajo tu propia responsabilidad.** Puede dejar de funcionar con cualquier actualización de Discord.
>
> **EN:** Built **for learning purposes only** (reverse engineering a Rust/ELF binary, x86-64 hooking, libopus internals).
> **Not affiliated with, endorsed by, or sponsored by Discord Inc.** Modifying the Discord client **violates its Terms of
> Service** and may get your account limited or terminated. Provided **"AS IS", without warranty of any kind**. The author
> **accepts no responsibility or liability** for any damage, loss, penalty or consequence arising from its use, modification,
> or from anything third parties do with it. **Use at your own risk.** It may break with any Discord update.
> "Discord" is a trademark of Discord Inc. No Discord code or assets are included in this repository.

## Elige tu plataforma

| Plataforma | Estado | Cómo funciona | Guía |
|---|---|---|---|
| **Linux** x86-64 | ✅ funciona, probado por el mantenedor | hook `LD_PRELOAD` en tiempo de ejecución; localiza las funciones por estructura, no por direcciones | [docs/linux.md](docs/linux.md) |
| **macOS** Apple Silicon | 🧪 contribución de la comunidad ([@Luqueee](https://github.com/Luqueee)), sin probar por el mantenedor | copia parcheada y re-firmada de la app; solo la build `2.0.101321` | [docs/macos.md](docs/macos.md) |
| **Windows** | no está aquí | usa el proyecto original [99f9/PhoenixStereo](https://github.com/99f9/PhoenixStereo) | — |

Inicio rápido en Linux (el resto en la guía):

```sh
./linux/install.sh      # compila, comprueba tu build, envuelve el arranque de Discord y activa el vigilante
phoenix-stereo check    # ¿está activo el parche?
```

> Un micro **mono** se envía como dual-mono: ganas calidad pero no anchura. El estéreo real necesita una fuente de 2 canales
> (dos micros, línea, instrumento).

## Estructura del repositorio

```
linux/    hook LD_PRELOAD, CLI, resolvedor y notas de análisis (core, hook, cli, analysis, tests)
macos/    parcheador de la copia de la app (patches.rs, main.rs, tools/)
shared/   constantes de Opus, decodificador de prólogos y config (copia recortada de 99f9/PhoenixStereo)
docs/     una guía por plataforma
```

## Contribuir

Las plataformas son independientes: un cambio en `macos/` no toca Linux y viceversa. Una build nueva de Discord puede
romper una plataforma sin afectar a la otra. Si añades una plataforma, crea su carpeta, su `docs/<plataforma>.md` y una
fila en la tabla. `cargo test --release` ejecuta todos los tests (no necesita Discord ni un Mac).

## Créditos y licencia

* Idea y lógica de Opus/ganancia: [99f9/PhoenixStereo](https://github.com/99f9/PhoenixStereo) (Windows, MIT); `shared/` es una copia
  recortada (ver `LICENSE.upstream`).
* Linux: Markox36. macOS: [@Luqueee](https://github.com/Luqueee).
* Licencia MIT, ver [`LICENSE`](LICENSE).
