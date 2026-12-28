# Cómo colaborar

¡Gracias por querer ayudar con WALD! *English is welcome too: open issues and pull requests in Spanish or English.*

## Antes de empezar

- **Fallas e ideas:** contalas en [Issues](https://github.com/SimonvWald/WALD/issues/new/choose).
- **Cambios grandes:** abrí primero una idea y esperá una respuesta, así no trabajás de más. Por ejemplo, el chat unificado o la versión para Linux.
- **Cambios chicos y arreglos:** podés mandar el pull request directo.

## Qué cuidamos

1. **Que sea liviano.** WALD corre al lado de un juego. Si tu cambio suma memoria, procesador o una librería nueva, contá cuánto y por qué.
2. **Que nadie tenga que configurar de nuevo.** Los ajustes y las escenas de versiones anteriores se tienen que seguir leyendo.
3. **Que sea seguro.** Las claves no se escriben en el registro ni se mandan a otro lado. WALD no inyecta nada en los juegos ni toca su memoria.

## Lo que más buscamos: optimizar

Todo lo que haga que WALD gaste menos procesador, placa o memoria al transmitir y grabar es bienvenido. Para que se pueda comparar, contá:

- tu PC (procesador, placa, memoria y versión de Windows) y qué juego tenías abierto;
- la misma prueba antes y después del cambio, con la misma escena, resolución y cuadros por segundo;
- si cambia algo de lo que se ve o se escucha.

Si no programás, una medición de tu PC también ayuda.

## El pull request

- Un tema por pull request, con una explicación corta de qué cambia y cómo lo probaste.
- Tiene que pasar `cargo test --release` desde la carpeta `app`.
- Los textos de la interfaz van en español dentro de `tr("…")` y se agregan a los archivos de `app/i18n`.
- No incluyas ejecutables ni archivos con tus claves.

Todo se revisa antes de sumarlo, y puede que algunas cosas no entren.

## Licencia de lo que mandás

Al mandar un cambio aceptás que se publique con la misma licencia que WALD, [GPL-3.0 o posterior](LICENSE), y confirmás que lo podés compartir. Seguís siendo quien tiene los derechos de lo que escribiste.

## Cuidado con los comandos de desconocidos

WALD nunca te va a pedir que pegues un comando para arreglar una falla. Si alguien te lo pide en un comentario, no lo hagas y avisanos.
