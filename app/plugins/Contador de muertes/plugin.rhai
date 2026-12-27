// Contador de muertes: tres botones y el número, que queda guardado.

fn mostrar_numero() {
    etiqueta("n", "💀 Muertes: " + leer("muertes", 0));
}

fn al_iniciar() {
    boton("mas", "+1");
    boton("menos", "−1");
    boton("cero", "Reiniciar");
    mostrar_numero();
}

fn al_boton(id) {
    let n = leer("muertes", 0);
    if id == "mas" { n += 1; }
    if id == "menos" && n > 0 { n -= 1; }
    if id == "cero" { n = 0; }
    guardar("muertes", n);
    mostrar_numero();
}
