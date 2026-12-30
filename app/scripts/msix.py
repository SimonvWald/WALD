"""Arma el paquete de WALD para la Microsoft Store. La firma la pone Microsoft al publicarlo.
Uso: python msix.py <WALD.exe> <versión> <salida.msix>
Los tres datos de la cuenta van en tienda.json (Partner Center, Identidad del producto):
  {"nombre": "...", "editor": "CN=...", "mostrar": "..."}"""
import json, os, re, shutil, subprocess, sys, tempfile
from pathlib import Path
from PIL import Image
exe, ver, out = Path(sys.argv[1]).resolve(), sys.argv[2], Path(sys.argv[3]).resolve(); R = Path(__file__).resolve().parent.parent
f = R / 'tienda.json'; C = json.loads(f.read_text(encoding='utf-8')) if f.exists() else dict(nombre='WALD.Prueba', editor='CN=WALD-Prueba', mostrar='WALD')
kit = sorted((Path(os.environ['ProgramFiles(x86)']) / 'Windows Kits/10/bin').glob('10.*/x64/makeappx.exe'))[-1].parent
XML = f'''<?xml version="1.0" encoding="utf-8"?>
<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10" xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10" xmlns:uap11="http://schemas.microsoft.com/appx/manifest/uap/windows10/11"
  xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities" IgnorableNamespaces="uap uap11 rescap">
  <Identity Name="{C['nombre']}" Publisher="{C['editor']}" Version="{ver}.0" ProcessorArchitecture="x64"/>
  <Properties><DisplayName>WALD</DisplayName><PublisherDisplayName>{C['mostrar']}</PublisherDisplayName><Logo>img\\StoreLogo.png</Logo></Properties>
  <Dependencies><TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.17763.0" MaxVersionTested="10.0.26100.0"/></Dependencies>
  <Resources><Resource Language="es"/><Resource Language="en-US"/><Resource Language="ru-RU"/><Resource Language="zh-CN"/></Resources>
  <Applications>
    <Application Id="WALD" Executable="WALD.exe" EntryPoint="Windows.FullTrustApplication">
      <uap:VisualElements DisplayName="WALD" Description="Transmit&#xED; y grab&#xE1; tus juegos desde Windows" BackgroundColor="transparent" Square150x150Logo="img\\Square150x150Logo.png" Square44x44Logo="img\\Square44x44Logo.png">
        <uap:DefaultTile Wide310x150Logo="img\\Wide310x150Logo.png"/>
      </uap:VisualElements>
    </Application>
  </Applications>
  <Capabilities>
    <Capability Name="internetClient"/>
    <uap11:Capability Name="graphicsCaptureWithoutBorder"/>
    <rescap:Capability Name="runFullTrust"/>
    <DeviceCapability Name="microphone"/>
    <DeviceCapability Name="webcam"/>
  </Capabilities>
</Package>'''
logo = Image.open(R / 'assets/logo.png').convert('RGBA'); logo = logo.crop(logo.getchannel('A').getbbox())
def ico(d, n, w, h, k=1.0):
    a = logo.copy(); s = min(w, h) * k; e = s / max(a.size); a = a.resize((max(1, round(a.width * e)), max(1, round(a.height * e))), Image.LANCZOS)
    c = Image.new('RGBA', (w, h)); c.alpha_composite(a, ((w - a.width) // 2, (h - a.height) // 2)); c.save(d / f'{n}.png', optimize=True)
def corre(*a):
    r = subprocess.run([str(x) for x in a], capture_output=True, text=True, errors='replace')
    if r.returncode: sys.exit(r.stdout[-1800:] + r.stderr[-800:])
with tempfile.TemporaryDirectory() as t:
    P = Path(t) / 'p'; d = P / 'img'; d.mkdir(parents=True); shutil.copy2(exe, P / 'WALD.exe'); (P / 'AppxManifest.xml').write_text(XML, encoding='utf-8')
    for e in (100, 125, 150, 200, 400):
        q = lambda x: round(x * e / 100)
        ico(d, f'Square150x150Logo.scale-{e}', q(150), q(150), .72); ico(d, f'Square44x44Logo.scale-{e}', q(44), q(44)); ico(d, f'Wide310x150Logo.scale-{e}', q(310), q(150), .72); ico(d, f'StoreLogo.scale-{e}', q(50), q(50))
    for s in (16, 24, 32, 48, 256): ico(d, f'Square44x44Logo.targetsize-{s}', s, s); ico(d, f'Square44x44Logo.targetsize-{s}_altform-unplated', s, s)
    corre(kit / 'makepri.exe', 'createconfig', '/cf', Path(t) / 'pri.xml', '/dq', 'es', '/o'); x = Path(t) / 'pri.xml'; x.write_text(re.sub(r'(?s)<packaging>.*?</packaging>', '', x.read_text(encoding='utf-8-sig')), encoding='utf-8')  # todo en un solo archivo
    corre(kit / 'makepri.exe', 'new', '/pr', P, '/cf', Path(t) / 'pri.xml', '/of', P / 'resources.pri', '/mn', P / 'AppxManifest.xml', '/o')
    out.unlink(missing_ok=True); corre(kit / 'makeappx.exe', 'pack', '/d', P, '/p', out, '/o')
print(out.name, round(out.stat().st_size / 1e6, 1), 'MB', C['nombre'], '(datos de prueba)' if not f.exists() else '')
