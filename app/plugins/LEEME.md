# Plugins de WALD

Un plugin es una **carpeta** adentro de `plugins` (al lado de `WALD.exe`) con:

- `plugin.rhai` — el código (obligatorio).
- `plugin.json` — nombre, autor, versión y descripción (opcional).
- Sus sonidos (`.mp3`, `.wav`, `.wma`), si usa.

Se prenden y apagan en **⚙ Ajustes → 🧩 Plugins**. Los botones y datos de los
plugins prendidos aparecen tocando **🧩** arriba a la derecha.

## Es seguro

Los plugins están encerrados. **No pueden**: abrir ni leer tus archivos, usar
internet, ver tus claves de stream ni la configuración, salir en vivo ni terminar
el vivo. Solo pueden hacer lo que está en la lista de abajo. Si un plugin se traba
(por ejemplo, un bucle infinito), WALD lo corta; si falla muchas veces seguidas, lo pausa.

## El lenguaje

Es [Rhai](https://rhai.rs/book/), parecido a JavaScript:

```rhai
let n = 5;
if n > 3 { aviso("es mayor"); } else { aviso("es menor"); }
aviso("Hola " + "mundo " + n);
```

Ojo: las funciones no ven las variables de afuera. Para recordar algo entre una
llamada y otra usá `guardar` y `leer` (abajo).

## Cuándo te llama WALD

Escribí la función con ese nombre y WALD la llama cuando pasa eso:

| Función | Cuándo |
|---|---|
| `fn al_iniciar()` | Al prender el plugin (o abrir WALD) |
| `fn al_alerta(tipo, usuario, detalle)` | Alerta de Kick. `tipo`: `"seguidor"`, `"sub"`, `"regalo"`, `"host"`, `"kicks"` o `"recompensa"` |
| `fn al_chat(usuario, mensaje)` | Cada mensaje del chat de Kick |
| `fn al_en_vivo()` | Cuando salís en vivo |
| `fn al_terminar()` | Cuando terminás el vivo |
| `fn al_escena(nombre)` | Cuando cambiás de escena |
| `fn cada_segundo()` | Una vez por segundo |
| `fn al_boton(id)` | Cuando tocan un botón del plugin |

## Lo que puede hacer

| Función | Qué hace |
|---|---|
| `aviso("texto")` | Muestra un aviso arriba de la vista previa |
| `sonido("archivo.mp3")` | Suena un sonido de la carpeta del plugin. `sonido("")` = el tic-tic de WALD |
| `escena("Nombre")` | Cambia a esa escena |
| `mostrar("Nombre de la fuente", true/false)` | Muestra u oculta una fuente de la escena actual |
| `guardar_clip()` | Guarda un clip de los últimos segundos |
| `boton("id", "Texto")` | Pone un botón en el panel 🧩 (hasta 12) |
| `etiqueta("id", "Texto")` | Pone o cambia un texto en el panel 🧩 |
| `guardar("clave", valor)` | Guarda un número, texto o `true/false` (queda aunque cierres WALD) |
| `leer("clave", porDefecto)` | Lee lo guardado (o `porDefecto` si no hay nada) |
| `print("texto")` | Escribe en «Mensajes» del plugin (para probar) |

Y para saber cómo está WALD:

| Función | Devuelve |
|---|---|
| `en_vivo()` | `true` si estás en vivo |
| `minutos_en_vivo()`, `segundos_en_vivo()` | Cuánto llevás en vivo |
| `escena_actual()` | El nombre de la escena |
| `escenas()` | La lista de escenas |
| `canal()` | Tu canal de Kick (en minúsculas) |

## Ejemplo

```rhai
// Cuenta muertes con dos botones.
fn al_iniciar() {
    boton("mas", "+1");
    boton("cero", "Reiniciar");
    etiqueta("n", "Muertes: " + leer("muertes", 0));
}

fn al_boton(id) {
    let n = leer("muertes", 0);
    if id == "mas" { n += 1; } else { n = 0; }
    guardar("muertes", n);
    etiqueta("n", "Muertes: " + n);
}
```

Mirá las carpetas de ejemplo que vienen con WALD: «Contador de muertes», «Gracias por
seguir», «Tomá agua» y «Comandos del chat».

## Probar y compartir

- Después de editar el `.rhai`, tocá **⟲ Recargar** en Ajustes → Plugins.
- Si algo falla, el error aparece en «Mensajes» del plugin.
- Para compartirlo, pasá la carpeta entera (sin `datos.json`, que es tu memoria guardada).
  Quien lo reciba lo instala con **📥 Instalar plugin…**, eligiendo el `plugin.rhai`.
- Comandos de chat: fijate quién escribió (`usuario`) antes de hacer algo, así no
  cualquiera del chat te cambia la escena. El ejemplo compara con `canal()`.
