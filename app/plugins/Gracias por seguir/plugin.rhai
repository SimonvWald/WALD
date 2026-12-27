// Avisa con el nombre de quien te sigue o se suscribe, y cuenta los de hoy.

fn al_iniciar() {
    guardar("seguidores", 0);
    guardar("subs", 0);
    etiqueta("hoy", "Hoy: 0 seguidores · 0 subs");
}

fn al_alerta(tipo, usuario, detalle) {
    if tipo == "seguidor" {
        aviso("¡Gracias por seguir, " + usuario + "!");
        guardar("seguidores", leer("seguidores", 0) + 1);
    } else if tipo == "sub" || tipo == "regalo" {
        aviso("¡Gracias " + usuario + "! " + detalle);
        guardar("subs", leer("subs", 0) + 1);
    } else {
        return;
    }
    sonido("");   // "" = el tic-tic de WALD. Poné un .mp3 en esta carpeta y escribí su nombre.
    etiqueta("hoy", "Hoy: " + leer("seguidores", 0) + " seguidores · " + leer("subs", 0) + " subs");
}
