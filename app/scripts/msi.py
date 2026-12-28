"""Arma WALD-Instalar.msi, un instalador estándar de Windows (por usuario, sin pedir administrador).
Uso: python msi.py <WALD.exe> <versión> <salida.msi> [--prueba]   (--prueba: otro nombre y otros códigos, para no tocar un WALD instalado)"""
import ctypes, subprocess, sys, tempfile, uuid
from ctypes import wintypes as W
from pathlib import Path
exe, ver, out = Path(sys.argv[1]).resolve(), sys.argv[2], Path(sys.argv[3]).resolve(); P = '--prueba' in sys.argv
N = 'WALD-prueba' if P else 'WALD'
ico = Path(__file__).parent.parent / 'assets/wald.ico'
g = lambda s: '{' + str(uuid.uuid5(uuid.NAMESPACE_URL, f'https://simonvwald.github.io/WALD/{N}/{s}')).upper() + '}'
m = ctypes.WinDLL('msi'); H = W.ULONG; S = W.LPCWSTR
for f, a in dict(MsiOpenDatabaseW=[S, ctypes.c_void_p, ctypes.POINTER(H)], MsiDatabaseOpenViewW=[H, S, ctypes.POINTER(H)], MsiViewExecute=[H, H], MsiCreateRecord=[W.UINT],
    MsiRecordSetStringW=[H, W.UINT, S], MsiRecordSetInteger=[H, W.UINT, ctypes.c_int], MsiRecordSetStreamW=[H, W.UINT, S], MsiCloseHandle=[H], MsiDatabaseCommit=[H],
    MsiGetSummaryInformationW=[H, S, W.UINT, ctypes.POINTER(H)], MsiSummaryInfoSetPropertyW=[H, W.UINT, W.UINT, ctypes.c_int, ctypes.c_void_p, S], MsiSummaryInfoPersist=[H]).items(): getattr(m, f).argtypes = a
m.MsiCreateRecord.restype = H
def ok(r, q=''):
    if r: raise SystemExit(f'error {r} {q}')
db = H(); out.unlink(missing_ok=True); ok(m.MsiOpenDatabaseW(str(out), 3, ctypes.byref(db)))
def sql(q, *v):
    h = H(); ok(m.MsiDatabaseOpenViewW(db, q, ctypes.byref(h)), q); r = m.MsiCreateRecord(max(len(v), 1))
    for i, x in enumerate(v, 1):
        if isinstance(x, Path): ok(m.MsiRecordSetStreamW(r, i, str(x)))
        elif isinstance(x, int): ok(m.MsiRecordSetInteger(r, i, x))
        elif x is not None: ok(m.MsiRecordSetStringW(r, i, x))
    ok(m.MsiViewExecute(h, r), q); m.MsiCloseHandle(r); m.MsiCloseHandle(h)
def tabla(n, cols, claves, filas):
    c = [x.split(' ', 1) for x in cols]
    sql(f"CREATE TABLE `{n}` ({', '.join(f'`{a}` {b}' for a, b in c)} PRIMARY KEY {', '.join(f'`{a}`' for a, _ in c[:claves])})")
    for f in filas: sql(f"INSERT INTO `{n}` ({', '.join(f'`{a}`' for a, _ in c)}) VALUES ({', '.join('?' * len(c))})", *f)
T, TN, I, IN, L = 'CHAR(72) NOT NULL', 'CHAR(255)', 'SHORT NOT NULL', 'SHORT', 'LONG NOT NULL'
# La misma que en src/camara.rs. En la prueba es otra, para no borrarle la cámara a un WALD de verdad.
CAM = '{7B1C5A52-3F0E-4D7A-9B64-57414C440001}' if not P else '{7B1C5A52-3F0E-4D7A-9B64-57414C4400FF}'
RUN = r'Software\Microsoft\Windows\CurrentVersion\Uninstall' + '\\' + N
tabla('Property', [f'Property {T}', 'Value LONGCHAR NOT NULL LOCALIZABLE'], 1, dict(ProductCode='{' + str(uuid.uuid4()).upper() + '}', UpgradeCode=g('mejora'), ProductName=N, ProductVersion=ver, Manufacturer='WALD',
    ProductLanguage='3082', ALLUSERS='2', MSIINSTALLPERUSER='1', ARPPRODUCTICON='wald.ico', ARPURLINFOABOUT='https://simonvwald.github.io/WALD/', ARPNOMODIFY='1', ARPNOREPAIR='1', SecureCustomProperties='VIEJA;NUEVA', MSIRESTARTMANAGERCONTROL='0').items())
tabla('Directory', [f'Directory {T}', f'Directory_Parent CHAR(72)', 'DefaultDir CHAR(255) NOT NULL LOCALIZABLE'], 1, [('TARGETDIR', None, 'SourceDir'), ('LocalAppDataFolder', 'TARGETDIR', '.'),
    ('PROGS', 'LocalAppDataFolder', 'Programs'), ('INSTALLDIR', 'PROGS', N if len(N) < 9 else f'WALDPR~1|{N}'), ('DesktopFolder', 'TARGETDIR', '.'), ('ProgramMenuFolder', 'TARGETDIR', '.')])
tabla('Component', [f'Component {T}', 'ComponentId CHAR(38)', f'Directory_ {T}', f'Attributes {I}', f'Condition {TN}', 'KeyPath CHAR(72)'], 1, [('Programa', g('programa'), 'INSTALLDIR', 4 | 256, None, 'rInst')])
tabla('Feature', ['Feature CHAR(38) NOT NULL', 'Feature_Parent CHAR(38)', 'Title CHAR(64) LOCALIZABLE', 'Description CHAR(255) LOCALIZABLE', f'Display {IN}', f'Level {I}', 'Directory_ CHAR(72)', f'Attributes {I}'], 1, [('Todo', None, 'WALD', None, 1, 1, 'INSTALLDIR', 0)])
tabla('FeatureComponents', ['Feature_ CHAR(38) NOT NULL', f'Component_ {T}'], 2, [('Todo', 'Programa')])
tabla('File', [f'File {T}', f'Component_ {T}', 'FileName CHAR(255) NOT NULL LOCALIZABLE', f'FileSize {L}', 'Version CHAR(72)', 'Language CHAR(20)', f'Attributes {IN}', f'Sequence {I}'], 1, [('WALD.exe', 'Programa', 'WALD.exe', exe.stat().st_size, ver + '.0', '3082', 512, 1)])
tabla('Media', [f'DiskId {I}', f'LastSequence {I}', 'DiskPrompt CHAR(64) LOCALIZABLE', 'Cabinet CHAR(255)', 'VolumeLabel CHAR(32)', 'Source CHAR(72)'], 1, [(1, 1, None, '#wald.cab', None, None)])
tabla('Shortcut', [f'Shortcut {T}', f'Directory_ {T}', 'Name CHAR(128) NOT NULL LOCALIZABLE', f'Component_ {T}', f'Target {T}', 'Arguments CHAR(255)', 'Description CHAR(255) LOCALIZABLE', f'Hotkey {IN}', 'Icon_ CHAR(72)', f'IconIndex {IN}', f'ShowCmd {IN}', 'WkDir CHAR(72)'], 1,
    [(k, d, N if len(N) < 9 else f'WALDPR~1|{N}', 'Programa', '[INSTALLDIR]WALD.exe', None, 'Estudio para transmitir en vivo', None, None, None, 1, 'INSTALLDIR') for k, d in (('sEsc', 'DesktopFolder'), ('sMenu', 'ProgramMenuFolder'))])
tabla('Registry', [f'Registry {T}', f'Root {I}', 'Key CHAR(255) NOT NULL LOCALIZABLE', 'Name CHAR(255) LOCALIZABLE', 'Value LONGCHAR LOCALIZABLE', f'Component_ {T}'], 1, [('rInst', 1, rf'Software\{N}', 'Carpeta', '[INSTALLDIR]', 'Programa'),
    # La cámara virtual la anota WALD la primera vez que se prende; con «-», al desinstalar se borra.
    ('rCam', 1, rf'Software\Classes\CLSID\{CAM}', '-', None, 'Programa'), ('rCamLista', 1, rf'Software\Classes\CLSID\{{860BB310-5D01-11D0-BD3B-00A0C911CE86}}\Instance\{CAM}', '-', None, 'Programa')])
# Si había un WALD puesto con el instalador anterior, queda este en su lugar: se saca solo su desinstalador y su entrada en Windows.
tabla('RemoveFile', [f'FileKey {T}', f'Component_ {T}', 'FileName CHAR(255) LOCALIZABLE', f'DirProperty {T}', f'InstallMode {I}'], 1, [('xDesinst', 'Programa', 'DESINS~1.EXE|Desinstalar WALD.exe', 'INSTALLDIR', 1), ('xCarpeta', 'Programa', None, 'INSTALLDIR', 2),
    ('xCam', 'Programa', 'WALDCA~1.DLL|WALD-camara.dll', 'INSTALLDIR', 2), ('xCamAnt', 'Programa', 'WALDCA~1.ANT|WALD-camara.anterior', 'INSTALLDIR', 2)])
tabla('RemoveRegistry', [f'RemoveRegistry {T}', f'Root {I}', 'Key CHAR(255) NOT NULL LOCALIZABLE', 'Name CHAR(255) LOCALIZABLE', f'Component_ {T}'], 1, [('xClave', 1, RUN, '-', 'Programa')])
tabla('Upgrade', ['UpgradeCode CHAR(38) NOT NULL', 'VersionMin CHAR(20)', 'VersionMax CHAR(20)', 'Language CHAR(255)', f'Attributes {L}', 'Remove CHAR(255)', f'ActionProperty {T}'], 5, [(g('mejora'), '0.0.1', ver, None, 256 | 512, None, 'VIEJA'), (g('mejora'), ver, None, None, 2, None, 'NUEVA')])
tabla('CustomAction', [f'Action {T}', f'Type {I}', 'Source CHAR(72)', 'Target CHAR(255)'], 1, [('YaHayNueva', 19, None, 'Ya hay una version mas nueva de WALD instalada.'), ('AbrirWALD', 210, 'WALD.exe', None)])
tabla('Icon', [f'Name {T}', 'Data OBJECT NOT NULL'], 1, [('wald.ico', ico)])
seq = [f'Action {T}', f'Condition {TN}', f'Sequence {IN}']
base = [('FindRelatedProducts', None, 25), ('YaHayNueva', 'NUEVA', 30), ('ValidateProductID', None, 700), ('CostInitialize', None, 800), ('FileCost', None, 900), ('CostFinalize', None, 1000)]
tabla('InstallUISequence', seq, 1, base + [('ExecuteAction', None, 1300)])
tabla('InstallExecuteSequence', seq, 1, base + [('InstallValidate', None, 1400), ('InstallInitialize', None, 1500), ('RemoveExistingProducts', None, 1510), ('ProcessComponents', None, 1600), ('UnpublishFeatures', None, 1800), ('RemoveRegistryValues', None, 2600),
    ('RemoveShortcuts', None, 3200), ('RemoveFiles', None, 3500), ('InstallFiles', None, 4000), ('CreateShortcuts', None, 4500), ('WriteRegistryValues', None, 5000), ('RegisterUser', None, 6000), ('RegisterProduct', None, 6100),
    ('PublishFeatures', None, 6300), ('PublishProduct', None, 6400), ('InstallFinalize', None, 6600), ('AbrirWALD', 'NOT REMOVE AND UILevel > 2', 6700)])
with tempfile.TemporaryDirectory() as t:
    d = Path(t) / 'c.ddf'; d.write_text(f'.Set Cabinet=on\n.Set Compress=on\n.Set CompressionType=LZX\n.Set CompressionMemory=21\n.Set MaxDiskSize=0\n.Set CabinetNameTemplate=wald.cab\n.Set DiskDirectoryTemplate=\n"{exe}" WALD.exe\n')
    subprocess.run(['makecab', '/F', str(d)], cwd=t, check=True, stdout=subprocess.DEVNULL)
    sql('INSERT INTO `_Streams` (`Name`, `Data`) VALUES (?, ?)', 'wald.cab', Path(t) / 'wald.cab')
    s = H(); ok(m.MsiGetSummaryInformationW(db, None, 12, ctypes.byref(s)))
    for i, v in {2: 'Instalador', 3: N, 4: 'WALD', 5: 'WALD', 6: 'Estudio gratis para transmitir en vivo', 7: 'x64;3082', 9: '{' + str(uuid.uuid4()).upper() + '}', 18: 'WALD'}.items(): ok(m.MsiSummaryInfoSetPropertyW(s, i, 30, 0, None, v))
    for i, v in {1: 1252, 14: 500, 15: 10, 19: 2}.items(): ok(m.MsiSummaryInfoSetPropertyW(s, i, 2 if i == 1 else 3, v, None, None))
    ok(m.MsiSummaryInfoPersist(s)); m.MsiCloseHandle(s); ok(m.MsiDatabaseCommit(db)); m.MsiCloseHandle(db)
print(out.name, round(out.stat().st_size / 1e6, 1), 'MB')
