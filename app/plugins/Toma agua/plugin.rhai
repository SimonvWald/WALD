// Recordatorio cada 30 minutos de vivo. Cambiá el número para otro tiempo.

fn cada_segundo() {
    if !en_vivo() { return; }
    let cada = 30;
    let m = minutos_en_vivo();
    if m > 0 && m % cada == 0 && leer("ultimo", -1) != m {
        guardar("ultimo", m);
        aviso("💧 Llevás " + m + " minutos en vivo: tomá agua y estirate");
        sonido("");
    }
}

fn al_terminar() {
    guardar("ultimo", -1);
}
