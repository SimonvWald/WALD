"""Dibuja el logo de WALD: un gato con anteojos cuya boca es la W. Genera varias opciones
(assets/logo-opcion-*.png) y una hoja para compararlas (docs/logo-opciones.png)."""
import sys
from pathlib import Path
from PIL import Image, ImageDraw, ImageFilter, ImageFont

AQUI = Path(__file__).resolve().parent.parent
K = 4  # se dibuja 4 veces más grande y se achica: bordes suaves
S = 1024 * K


def p(*xy):
    return [v * K for v in xy]


def degradado(stops):
    g = Image.new("RGB", (256, 256))
    px = g.load()
    for y in range(256):
        for x in range(256):
            t = (x + y) / 510
            for (a, ca), (b, cb) in zip(stops, stops[1:]):
                if a <= t <= b:
                    k = (t - a) / (b - a)
                    px[x, y] = tuple(int(ca[i] + (cb[i] - ca[i]) * k) for i in range(3))
                    break
    return g.resize((S, S), Image.BICUBIC).convert("RGBA")


WALD = [(0.0, (110, 60, 255)), (0.5, (236, 64, 160)), (1.0, (0, 214, 200))]


def cabeza(d, fill):
    """Cara redonda con dos orejas."""
    d.polygon(p(200, 470, 232, 118, 470, 300), fill=fill)
    d.polygon(p(824, 470, 792, 118, 554, 300), fill=fill)
    d.ellipse(p(170, 250, 854, 900), fill=fill)


def orejas_adentro(d, fill):
    d.polygon(p(250, 380, 268, 190, 400, 300), fill=fill)
    d.polygon(p(774, 380, 756, 190, 624, 300), fill=fill)


def anteojos(d, color, lente=None, grosor=34):
    for cx in (372, 652):
        box = p(cx - 118, 470 - 105, cx + 118, 470 + 105)
        if lente:
            d.rounded_rectangle(box, radius=95 * K, fill=lente)
        d.rounded_rectangle(box, radius=95 * K, outline=color, width=grosor * K)
    # Puente y patillas.
    d.line(p(490, 455, 534, 455), fill=color, width=grosor * K)
    d.line(p(254, 430, 190, 400), fill=color, width=(grosor - 6) * K)
    d.line(p(770, 430, 834, 400), fill=color, width=(grosor - 6) * K)


def ojos(d, color):
    # Ojos felices, como arquitos.
    for cx in (372, 652):
        d.arc(p(cx - 48, 445, cx + 48, 525), 200, 340, fill=color, width=22 * K)


def boca_w(d, color, grosor=40):
    """La boca del gato: una W."""
    pts = p(372, 690, 442, 790, 512, 718, 582, 790, 652, 690)
    d.line(pts, fill=color, width=grosor * K, joint="curve")
    r = grosor * K // 2
    for x, y in (pts[0:2], pts[-2:]):
        d.ellipse([x - r, y - r, x + r, y + r], fill=color)


def nariz(d, color):
    d.rounded_rectangle(p(486, 618, 538, 650), radius=14 * K, fill=color)


def bigotes(d, color):
    for y, dy in ((640, -14), (690, 10)):
        d.line(p(250, y, 120, y + dy * 3), fill=color, width=14 * K)
        d.line(p(774, y, 904, y + dy * 3), fill=color, width=14 * K)


def fondo_redondeado(img, fill_img):
    m = Image.new("L", (S, S), 0)
    ImageDraw.Draw(m).rounded_rectangle(p(24, 24, 1000, 1000), radius=230 * K, fill=255)
    img.paste(fill_img, (0, 0), m)
    return m


def brillo(img, mask):
    glow = Image.new("L", (S, S), 0)
    ImageDraw.Draw(glow).ellipse(p(-200, -640, 1224, 400), fill=55)
    glow = Image.composite(glow, Image.new("L", (S, S), 0), mask)
    blanco = Image.new("L", (S, S), 255)
    return Image.alpha_composite(img, Image.merge("RGBA", (blanco, blanco, blanco, glow)))


def sombra(img, forma, offset=(0, 26), blur=30, alpha=120):
    sh = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    a = forma.split()[3].point(lambda v: v * alpha // 255)
    sh.putalpha(a)
    sh = sh.transform(sh.size, Image.AFFINE, (1, 0, -offset[0] * K, 0, 1, -offset[1] * K))
    return Image.alpha_composite(img, sh.filter(ImageFilter.GaussianBlur(blur * K)))


def opcion_a():
    """Gato blanco sobre el degradado de WALD."""
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    m = fondo_redondeado(img, degradado(WALD))
    img = brillo(img, m)
    gato = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    d = ImageDraw.Draw(gato)
    cabeza(d, (255, 255, 255, 255))
    img = sombra(img, gato)
    img = Image.alpha_composite(img, gato)
    d = ImageDraw.Draw(img)
    orejas_adentro(d, (255, 170, 205, 255))
    oscuro = (34, 18, 58, 255)
    anteojos(d, oscuro, lente=(200, 230, 255, 255))
    ojos(d, oscuro)
    nariz(d, (240, 90, 150, 255))
    boca_w(d, oscuro)
    return img


def opcion_b():
    """Neón: líneas con el degradado sobre fondo oscuro."""
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    fondo_redondeado(img, Image.new("RGBA", (S, S), (20, 14, 34, 255)))
    lineas = Image.new("L", (S, S), 0)
    d = ImageDraw.Draw(lineas)
    # Contorno de la cabeza: cabeza llena menos cabeza achicada.
    llena = Image.new("L", (S, S), 0)
    cabeza(ImageDraw.Draw(llena), 255)
    adentro = Image.new("L", (S, S), 0)
    da = ImageDraw.Draw(adentro)
    da.polygon(p(232, 455, 256, 175, 452, 318), fill=255)
    da.polygon(p(792, 455, 768, 175, 572, 318), fill=255)
    da.ellipse(p(204, 284, 820, 866), fill=255)
    borde = Image.composite(llena, Image.new("L", (S, S), 0), Image.eval(adentro, lambda v: 255 - v))
    lineas.paste(255, (0, 0), borde)
    anteojos(d, 255, grosor=30)
    ojos(d, 255)
    nariz(d, 255)
    boca_w(d, 255, grosor=38)
    color = degradado(WALD)
    neon = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    neon.paste(color, (0, 0), lineas)
    halo = neon.filter(ImageFilter.GaussianBlur(26 * K))
    img = Image.alpha_composite(img, halo)
    img = Image.alpha_composite(img, halo)
    return Image.alpha_composite(img, neon)


def opcion_c():
    """Solo el gato (sin cuadrado), con el degradado y bigotes."""
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    forma = Image.new("L", (S, S), 0)
    cabeza(ImageDraw.Draw(forma), 255)
    gato = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    gato.paste(degradado(WALD), (0, 0), forma)
    img = sombra(img, gato, blur=24, alpha=110)
    img = Image.alpha_composite(img, gato)
    d = ImageDraw.Draw(img)
    orejas_adentro(d, (255, 255, 255, 90))
    blanco = (255, 255, 255, 255)
    anteojos(d, (24, 14, 40, 255), lente=(255, 255, 255, 235))
    ojos(d, (24, 14, 40, 255))
    nariz(d, blanco)
    boca_w(d, blanco, grosor=44)
    bigotes(d, (255, 255, 255, 220))
    return img


def gato_tux(img, marco=(236, 64, 160, 255), lentes=True):
    """Gato blanco y negro (tuxedo), ojos verdes, anteojos y la boca en W."""
    negro = (30, 26, 34, 255)
    blanco = (250, 248, 245, 255)
    forma = Image.new("L", (S, S), 0)
    cabeza(ImageDraw.Draw(forma), 255)
    gato = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    gato.paste(negro, (0, 0), forma)
    # Manchas blancas: la franja de la frente (corrida un poco a un lado) y el hocico.
    mancha = Image.new("L", (S, S), 0)
    dm = ImageDraw.Draw(mancha)
    dm.polygon(p(478, 250, 548, 250, 600, 400, 640, 600, 330, 620, 380, 430), fill=255)
    dm.ellipse(p(236, 540, 788, 960), fill=255)
    mancha = mancha.filter(ImageFilter.GaussianBlur(6 * K))
    mancha = Image.composite(mancha, Image.new("L", (S, S), 0), forma)
    gato.paste(blanco, (0, 0), mancha)
    img = sombra(img, gato, blur=26, alpha=120)
    img = Image.alpha_composite(img, gato)
    d = ImageDraw.Draw(img)
    orejas_adentro(d, (120, 80, 92, 255))
    # Ojos verdes con la pupila finita.
    for cx in (372, 652):
        d.ellipse(p(cx - 62, 470 - 54, cx + 62, 470 + 54), fill=(156, 186, 74, 255))
        d.ellipse(p(cx - 13, 470 - 48, cx + 13, 470 + 48), fill=(16, 14, 18, 255))
        d.ellipse(p(cx + 18, 470 - 34, cx + 36, 470 - 16), fill=(255, 255, 255, 230))
    if lentes:
        anteojos(d, marco, lente=None, grosor=30)
    # Nariz rosa con la punta de arriba negra.
    d.polygon(p(476, 610, 548, 610, 512, 668), fill=(240, 160, 182, 255))
    d.rounded_rectangle(p(472, 598, 552, 628), radius=14 * K, fill=negro)
    boca_w(d, negro, grosor=44)
    for y, dy in ((660, -12), (705, 12)):
        d.line(p(270, y, 110, y + dy * 3), fill=(255, 255, 255, 235), width=9 * K)
        d.line(p(754, y, 914, y + dy * 3), fill=(255, 255, 255, 235), width=9 * K)
    return img


def tux_degradado():
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    m = fondo_redondeado(img, degradado(WALD))
    img = brillo(img, m)
    return gato_tux(img, marco=(255, 255, 255, 255))


def tux_oscuro():
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    fondo_redondeado(img, degradado([(0.0, (40, 22, 70)), (1.0, (14, 10, 26))]))
    return gato_tux(img)


def tux_solo():
    return gato_tux(Image.new("RGBA", (S, S), (0, 0, 0, 0)))


def hoja_opciones(opciones, nombre):
    chicas = []
    for k, f in opciones.items():
        im = f().resize((1024, 1024), Image.LANCZOS)
        im.save(AQUI / "assets" / f"logo-opcion-{k}.png")
        chicas.append((k, im))
    out = Image.new("RGB", (len(chicas) * 420 + 40, 560), (242, 240, 248))
    d = ImageDraw.Draw(out)
    try:
        f = ImageFont.truetype("seguisb.ttf", 34)
    except OSError:
        f = ImageFont.load_default()
    for i, (k, im) in enumerate(chicas):
        x = 20 + i * 420
        g = im.resize((380, 380), Image.LANCZOS)
        out.paste(g, (x + 20, 20), g)
        for j, n in enumerate((64, 32)):
            t = im.resize((n, n), Image.LANCZOS)
            out.paste(t, (x + 120 + j * 110, 440 + (64 - n) // 2), t)
        d.text((x + 20, 470), k.upper(), fill=(60, 40, 90), font=f)
    out.save(AQUI / "docs" / nombre)


def main():
    if "final" in sys.argv:
        # El logo elegido: el gato blanco y negro solo, sin anteojos.
        im = gato_tux(Image.new("RGBA", (S, S), (0, 0, 0, 0)), lentes=False).resize((1024, 1024), Image.LANCZOS)
        im.save(AQUI / "assets" / "logo.png")
        prev = Image.new("RGB", (1024 + 2 * 96 + 96, 1024), (242, 240, 248))
        prev.paste(im, (0, 0), im)
        for j, n in enumerate((128, 64, 32, 16)):
            t = im.resize((n, n), Image.LANCZOS)
            prev.paste(t, (1024 + 40, 40 + j * 200), t)
        prev.save(AQUI / "docs" / "logo-final.png")
        print("ok")
        return
    if "tux" in sys.argv:
        hoja_opciones({"1": tux_degradado, "2": tux_oscuro, "3": tux_solo}, "logo-opciones-2.png")
        print("ok")
        return
    salida = AQUI / "assets"
    opciones = {"a": opcion_a(), "b": opcion_b(), "c": opcion_c()}
    chicas = []
    for k, im in opciones.items():
        im = im.resize((1024, 1024), Image.LANCZOS)
        im.save(salida / f"logo-opcion-{k}.png")
        chicas.append((k, im))
    # Hoja de comparación: cada opción grande y en tamaño ícono.
    hoja = Image.new("RGB", (3 * 420 + 40, 560), (242, 240, 248))
    d = ImageDraw.Draw(hoja)
    try:
        f = ImageFont.truetype("seguisb.ttf", 34)
    except OSError:
        f = ImageFont.load_default()
    for i, (k, im) in enumerate(chicas):
        x = 20 + i * 420
        hoja.paste(im.resize((380, 380), Image.LANCZOS), (x + 20, 20), im.resize((380, 380), Image.LANCZOS))
        for j, n in enumerate((64, 32)):
            t = im.resize((n, n), Image.LANCZOS)
            hoja.paste(t, (x + 120 + j * 110, 440 + (64 - n) // 2), t)
        d.text((x + 20, 470), k.upper(), fill=(60, 40, 90), font=f)
    (AQUI / "docs").mkdir(exist_ok=True)
    hoja.save(AQUI / "docs" / "logo-opciones.png")
    print("ok")


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    main()
