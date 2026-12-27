"""Arma el ícono de WALD (assets/wald.ico) desde assets/wald-foto.png, o lo dibuja si no está, y, si se pasa un .exe, se lo incrusta como recurso 1."""
import ctypes, io, struct, sys
from pathlib import Path
from PIL import Image, ImageDraw, ImageFilter, ImageFont

AQUI = Path(__file__).resolve().parent.parent
SIZES = [256, 128, 64, 48, 32, 24, 16]


def dibujar(n: int) -> Image.Image:
    s = 1024
    img = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    # Degradado diagonal: violeta → fucsia → turquesa.
    grad = Image.new("RGBA", (s, s))
    px = grad.load()
    stops = [(0.0, (110, 60, 255)), (0.5, (236, 64, 160)), (1.0, (0, 214, 200))]
    for y in range(s):
        for x in range(s):
            t = (x + y) / (2 * s - 2)
            for (a, ca), (b, cb) in zip(stops, stops[1:]):
                if a <= t <= b:
                    k = (t - a) / (b - a)
                    px[x, y] = tuple(int(ca[i] + (cb[i] - ca[i]) * k) for i in range(3)) + (255,)
                    break
    mask = Image.new("L", (s, s), 0)
    ImageDraw.Draw(mask).rounded_rectangle([40, 40, s - 40, s - 40], radius=230, fill=255)
    img.paste(grad, (0, 0), mask)
    # Brillo de vidrio arriba.
    glow = Image.new("L", (s, s), 0)
    ImageDraw.Draw(glow).ellipse([-200, -620, s + 200, 430], fill=70)
    glow = Image.composite(glow, Image.new("L", (s, s), 0), mask)
    blanco = Image.new("L", (s, s), 255)
    img = Image.alpha_composite(img, Image.merge("RGBA", (blanco, blanco, blanco, glow)))
    # W blanca con sombra.
    d = ImageDraw.Draw(img)
    w = [(205, 300), (330, 300), (412, 600), (512, 360), (612, 600), (694, 300), (819, 300), (668, 760), (562, 760), (512, 640), (462, 760), (356, 760)]
    sombra = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    ImageDraw.Draw(sombra).polygon([(x + 14, y + 22) for x, y in w], fill=(30, 0, 60, 150))
    img = Image.alpha_composite(img, sombra.filter(ImageFilter.GaussianBlur(18)))
    ImageDraw.Draw(img).polygon(w, fill=(255, 255, 255, 255))
    return img.resize((n, n), Image.LANCZOS)


def desde_foto(ruta: str) -> Image.Image:
    """Usa una imagen propia: recorta el dibujo (lo que no es blanco), lo centra y le pone fondo redondeado."""
    foto = Image.open(ruta).convert("RGBA")
    gris = foto.convert("L").point(lambda v: 255 if v < 235 else 0)
    caja = gris.getbbox() or (0, 0, *foto.size)
    dib = foto.crop(caja)
    lado = int(max(dib.size) * 1.08)
    s = 1024
    lienzo = Image.new("RGBA", (lado, lado), (255, 255, 255, 255))
    lienzo.paste(dib, ((lado - dib.width) // 2, (lado - dib.height) // 2), dib)
    lienzo = lienzo.resize((s - 80, s - 80), Image.LANCZOS)
    img = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    mask = Image.new("L", (s - 80, s - 80), 0)
    ImageDraw.Draw(mask).rounded_rectangle([0, 0, s - 81, s - 81], radius=210, fill=255)
    img.paste(lienzo, (40, 40), mask)
    return img


def main():
    if len(sys.argv) > 2 and sys.argv[1] == "--foto":
        base = desde_foto(sys.argv[2])
        del sys.argv[1:3]
    elif (AQUI / "assets" / "logo.png").exists():
        # El logo dibujado (scripts/logo_gato.py final), ya con fondo transparente.
        base = Image.open(AQUI / "assets" / "logo.png").convert("RGBA").resize((1024, 1024), Image.LANCZOS)
    elif (AQUI / "assets" / "wald-foto.png").exists():
        base = desde_foto(str(AQUI / "assets" / "wald-foto.png"))
    else:
        base = dibujar(1024)
    imgs = {n: base.resize((n, n), Image.LANCZOS) for n in SIZES}
    (AQUI / "assets").mkdir(exist_ok=True)
    base.resize((256, 256), Image.LANCZOS).save(AQUI / "assets" / "wald.ico", sizes=[(n, n) for n in SIZES])
    base.resize((512, 512), Image.LANCZOS).save(AQUI / "assets" / "wald.png")
    if len(sys.argv) < 2:
        return
    exe = sys.argv[1]
    pngs = []
    for n in SIZES:
        b = io.BytesIO(); imgs[n].save(b, "PNG"); pngs.append((n, b.getvalue()))
    k = ctypes.WinDLL("kernel32", use_last_error=True)
    k.BeginUpdateResourceW.restype = ctypes.c_void_p
    k.UpdateResourceW.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_ushort, ctypes.c_char_p, ctypes.c_uint]
    k.EndUpdateResourceW.argtypes = [ctypes.c_void_p, ctypes.c_bool]
    h = k.BeginUpdateResourceW(exe, False)
    if not h:
        raise SystemExit(f"no se pudo abrir {exe}: {ctypes.get_last_error()}")
    group = struct.pack("<HHH", 0, 1, len(pngs))
    for i, (n, data) in enumerate(pngs, start=1):
        if not k.UpdateResourceW(h, 3, i, 0, data, len(data)):  # RT_ICON
            raise SystemExit(f"falló el ícono {n}: {ctypes.get_last_error()}")
        group += struct.pack("<BBBBHHIH", n % 256, n % 256, 0, 0, 1, 32, len(data), i)
    if not k.UpdateResourceW(h, 14, 1, 0, group, len(group)):  # RT_GROUP_ICON, id 1
        raise SystemExit(f"falló el grupo: {ctypes.get_last_error()}")
    if not k.EndUpdateResourceW(h, False):
        raise SystemExit(f"no se pudo guardar: {ctypes.get_last_error()}")
    print(f"ícono incrustado en {exe}")


main()
