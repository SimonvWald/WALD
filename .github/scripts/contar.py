"""Anota cuántas veces se bajó cada versión de WALD desde la revisión anterior.
Solo lee el número que publica GitHub: no hay datos de quién descarga."""
import json, os, sys
from datetime import datetime, timezone

DESDE = (1, 0, 3)  # se cuenta a partir de esta versión


def numero(tag):
    return tuple(int(x) for x in tag.lstrip('v').split('.'))


def contar(versiones, datos, ahora):
    datos = datos or {'inicio': ahora, 'revisado': None, 'cuenta': {}, 'cambios': []}
    for v in versiones:
        if v.get('draft') or numero(v['tag_name']) < DESDE:
            continue
        tag = v['tag_name'].lstrip('v')
        n = sum(a['download_count'] for a in v['assets'] if a['name'].endswith(('.exe', '.msi')))
        nuevas = n - datos['cuenta'].get(tag, 0)
        if nuevas > 0:
            desde = datos['revisado'] if tag in datos['cuenta'] else max(v['published_at'], datos['revisado'] or '')
            datos['cambios'].append({'version': tag, 'n': nuevas, 'desde': desde, 'hasta': ahora})
        datos['cuenta'][tag] = n
    datos['revisado'] = ahora
    return datos


if __name__ == '__main__':
    versiones = json.load(open(sys.argv[1], encoding='utf-8'))
    datos = json.load(open(sys.argv[2], encoding='utf-8')) if os.path.exists(sys.argv[2]) else None
    ahora = datetime.now(timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')
    json.dump(contar(versiones, datos, ahora), open(sys.argv[2], 'w', encoding='utf-8'), indent=1)
