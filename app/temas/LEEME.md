# Temas de WALD

Un tema de WALD es un archivo `.json` chiquito con 8 colores. Lo podés hacer
dentro de WALD (⚙ Ajustes → Apariencia → «Crear tu tema») o a mano con el
Bloc de notas, y compartirlo con quien quieras.

## Cómo instalar un tema

- **Desde WALD:** ⚙ Ajustes → Apariencia → **📥 Importar tema…** y elegí el archivo.
- **A mano:** copialo en la carpeta `temas`, al lado de `WALD.exe`
  (Ajustes → Apariencia → **📂 Carpeta de temas** la abre).

WALD también importa **temas de OBS**: los nuevos (`.ovt`, `.obt`, de OBS 30 o más)
y los viejos (`.qss`). Toma sus colores; las formas de los botones siguen
siendo las de WALD.

## Cómo es el archivo

```json
{
  "nombre": "Mi tema",
  "autor": "tu nombre",
  "vidrio": true,
  "opacidad": 0.35,
  "colores": {
    "fondo":   "#0a120b46",
    "panel":   "#0d1710a0",
    "control": "#1e3324b4",
    "hover":   "#2b4a33c8",
    "acento":  "#53fc18",
    "texto":   "#effff0",
    "suave":   "#9fbfa6",
    "en_vivo": "#ff4d6a"
  }
}
```

| Campo | Qué pinta |
|---|---|
| `fondo` | Lo de atrás de todo |
| `panel` | Paneles: escenas, fuentes, audio, destinos |
| `control` | Botones y casillas |
| `hover` | Botón con el mouse encima |
| `acento` | Lo elegido y lo destacado |
| `texto` | Letras |
| `suave` | Títulos chicos y ayudas |
| `en_vivo` | Botón «Terminar» y avisos de vivo |

- Los colores van como `#rrggbb`. Con `#rrggbbaa` le das transparencia
  (`ff` = opaco, `00` = invisible); se nota con `"vidrio": true`.
- `vidrio`: `true` deja ver borroso lo que hay detrás de la ventana (Windows 11).
- `opacidad` (de 0 a 1): con vidrio, cuánto tapa el fondo.
- Si un color está mal escrito, WALD usa el suyo en ese lugar y el tema igual carga.

## Letra propia, tamaño y esquinas

Un tema también puede traer **su propia letra**:

```json
  "letra": "Monocraft.ttf",
  "tamano_letra": 0.82,
  "esquinas": 0
```

- `letra`: un archivo `.ttf` u `.otf` que va al lado del `.json` (WALD lo copia a
  la carpeta `temas` al importarlo). Los íconos y emojis que la letra no tenga
  salen de la letra de siempre.
- `tamano_letra`: 1 es normal; las letras anchas se ven mejor más chicas (0.8 – 0.9).
- `esquinas`: 1 es redondeado como siempre, 0 es cuadrado.

Si compartís un tema con letra, pasá **los dos archivos** (el `.json` y la letra);
«Exportar el tema actual» ya los deja juntos. Usá letras con licencia libre
(por ejemplo OFL) y pasá también su licencia.

El tema «Estilo Minecraft» usa **Monocraft**, de Idrees Hassan, con licencia
SIL Open Font License 1.1 (está en `Monocraft-LICENCIA.txt`).
