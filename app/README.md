# Código de WALD

WALD es un programa nativo de Windows para grabar y transmitir a varias plataformas a la vez. Está escrito en Rust.

La captura, la composición y el encoder trabajan sobre texturas de la GPU. El video se codifica una sola vez y el mismo resultado se manda a todos los destinos horizontales; si hay alguno vertical, se suma un encode de 1080×1920. Si la placa no tiene un encoder compatible, WALD usa el procesador.

## Compilar

Hace falta Windows 10 u 11 de 64 bits y [Rust](https://rustup.rs), con la toolchain `stable-x86_64-pc-windows-msvc` o `stable-x86_64-pc-windows-gnu`.

```powershell
cd app
cargo test --release
cargo build --release
```

El programa queda en `app\target\release\vivo.exe`. «Vivo» era el nombre anterior.

- **Rutas largas:** Windows puede fallar si la carpeta del proyecto está muy adentro. Clonalo en una ruta corta, como `C:\wald`.
- **Versiones fijas:** `windows` 0.58, `native-tls` 0.2.14 y `schannel` 0.1.27 están fijadas para que también compile con la toolchain GNU.
- **Shaders:** los `.cso` de `src/shaders` son los `.hlsl` de esa carpeta ya compilados.
- **Cámara virtual:** `assets/WALD-camara.dll` es el código de `camara/` ya compilado. Si lo cambiás, armala de nuevo con `scripts/armar-camara.sh`.
- **Instalador:** `armar-publico.sh` arma los ejecutables sin rutas de tu PC adentro, y `scripts/msi.py` arma el `.msi`. Necesitan Git Bash y Python.

WALD guarda todo al lado del ejecutable: los ajustes y las claves en `vivo.ini`, y las escenas en `vivo-escenas.json`. **Nunca subas tu `vivo.ini` ni tu `vivo.log`.**

## Dónde está cada cosa

| Archivo | Qué hace |
| --- | --- |
| `main.rs` | Arranque: ventana o línea de comandos |
| `host.rs` | Ventana de Win32 que dibuja egui con Direct3D 11 |
| `ui.rs` y `ui_*.rs` | La interfaz: vista previa, fuentes, ajustes, temas, perfiles, plugins y resumen |
| `scene.rs` | Escenas, carpetas, fuentes y audio guardados |
| `sources.rs`, `media.rs`, `browser.rs` | Fuentes: pantalla, ventana, cámara, imagen, texto, video y páginas web |
| `capture.rs`, `gfx.rs` | Dispositivo de la GPU, compositor y shaders |
| `camara.rs` y `camara/` | Cámara virtual: WALD deja la imagen en memoria compartida y un filtro de DirectShow la muestra en los demás programas |
| `encoder.rs` | H.264 con la placa o con el procesador (Media Foundation) |
| `audio.rs`, `fx.rs` | Captura con WASAPI, mezcla, AAC y efectos del micrófono |
| `engine.rs` | Une captura, encoder, audio y destinos |
| `output.rs`, `rtmp.rs` | Reparto a los destinos, reconexión y cliente RTMP/RTMPS |
| `flv.rs`, `mp4.rs` | Archivos de grabación y clips |
| `chat.rs`, `alerts.rs`, `kick_api.rs` | Chat, alertas y título de Kick |
| `plugins.rs` | Plugins en Rhai, sin acceso a archivos ni a internet |
| `obs.rs` | Traer y llevar escenas de OBS y Streamlabs |
| `update.rs` | Aviso de versión nueva y actualización |
| `i18n.rs` | Idiomas. Los textos están en `i18n/` |

## Qué falta

- Cámara virtual para programas de 32 bits y para los que solo aceptan cámaras de Media Foundation, como la app Cámara de Windows.
- Pantalla verde (quitar el fondo de la cámara).
- Chat unificado de Kick, Twitch y YouTube.
- Versión para Linux. Hoy casi todo depende de Windows: hay que separar la captura, el encoder, el audio y la ventana.

Si querés encarar algo, leé primero [cómo colaborar](../CONTRIBUTING.md).
