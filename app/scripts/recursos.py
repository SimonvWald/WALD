"""Pone en un .exe el ícono, el nombre, la versión y el manifiesto (y, en el instalador, WALD.exe como recurso).
Uso: python recursos.py <exe> <versión> <descripción> [WALD.exe]"""
import ctypes, struct, sys
from ctypes import wintypes as W
from pathlib import Path
exe, ver, desc = sys.argv[1:4]; carga = sys.argv[4] if len(sys.argv) > 4 else None
AQUI = Path(__file__).parent.parent; ES = 0x0C0A
k = ctypes.WinDLL('kernel32', use_last_error=True)
k.BeginUpdateResourceW.restype = W.HANDLE; k.BeginUpdateResourceW.argtypes = [W.LPCWSTR, W.BOOL]
k.UpdateResourceW.argtypes = [W.HANDLE, ctypes.c_void_p, ctypes.c_void_p, W.WORD, ctypes.c_char_p, W.DWORD]; k.EndUpdateResourceW.argtypes = [W.HANDLE, W.BOOL]
def ok(r):
    if not r: raise ctypes.WinError(ctypes.get_last_error())
    return r
u = lambda s: (s + '\0').encode('utf-16le')
pad = lambda b: b + b'\0' * (-len(b) % 4)
def nodo(clave, valor=b'', hijos=(), texto=False):
    c = pad(b'\0' * 6 + u(clave)) + valor
    for h in hijos: c = pad(c) + h
    return struct.pack('<HHH', len(c), len(valor) // 2 if texto else len(valor), int(texto)) + c[6:]
n = [int(x) for x in ver.split('.')] + [0] * 4
fijo = struct.pack('<13I', 0xFEEF04BD, 0x10000, n[0] << 16 | n[1], n[2] << 16 | n[3], n[0] << 16 | n[1], n[2] << 16 | n[3], 0x3F, 0, 0x40004, 1, 0, 0, 0)
nombre = 'WALD-Instalar.exe' if carga else 'WALD-camara.dll' if exe.lower().endswith('.dll') else 'WALD.exe'
datos = dict(CompanyName='WALD', FileDescription=desc, FileVersion=ver, InternalName=nombre, LegalCopyright='WALD', OriginalFilename=nombre, ProductName='WALD', ProductVersion=ver)
version = nodo('VS_VERSION_INFO', fijo, [nodo('StringFileInfo', hijos=[nodo('0C0A04B0', hijos=[nodo(a, u(b), texto=True) for a, b in datos.items()], texto=True)], texto=True),
    nodo('VarFileInfo', hijos=[nodo('Translation', struct.pack('<HH', ES, 1200))], texto=True)])
# asInvoker: no pide administrador. El aspecto y la escala los sigue manejando el programa.
dep = '<dependency><dependentAssembly><assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/></dependentAssembly></dependency>' if carga else ''
mani = ('<?xml version="1.0" encoding="UTF-8" standalone="yes"?><assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">'
    f'<assemblyIdentity type="win32" name="WALD.{"Instalador" if carga else "Estudio"}" version="{n[0]}.{n[1]}.{n[2]}.0" processorArchitecture="amd64"/><description>{desc}</description>'
    '<trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges><requestedExecutionLevel level="asInvoker" uiAccess="false"/></requestedPrivileges></security></trustInfo>'
    f'<compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1"><application><supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}"/></application></compatibility>{dep}</assembly>').encode()
h = ok(k.BeginUpdateResourceW(exe, False))
pon = lambda t, i, b, l=ES: ok(k.UpdateResourceW(h, t, i, l, b, len(b)))
ico = (AQUI / 'assets/wald.ico').read_bytes(); c = struct.unpack_from('<H', ico, 4)[0]; grupo = struct.pack('<HHH', 0, 1, c)
for i in range(c):
    e = ico[6 + i * 16:22 + i * 16]; largo, pos = struct.unpack_from('<II', e, 8); pon(3, i + 1, ico[pos:pos + largo]); grupo += e[:12] + struct.pack('<H', i + 1)
pon(14, 1, grupo); pon(16, 1, version)
if not exe.lower().endswith('.dll'): pon(24, 1, mani, 0)
if carga: pon(10, 101, Path(carga).read_bytes(), 0)
ok(k.EndUpdateResourceW(h, False)); print('recursos', Path(exe).name)
