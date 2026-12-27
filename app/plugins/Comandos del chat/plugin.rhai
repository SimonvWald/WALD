// Comandos que solo puede usar el dueño del canal (vos).

fn al_chat(usuario, mensaje) {
    if usuario.to_lower() != canal() { return; }   // cualquier otro: no hace nada
    let m = mensaje;
    m.trim();                                      // saca espacios de los costados
    if m == "!clip" {
        guardar_clip();
        aviso("Clip pedido desde el chat");
    } else if m.starts_with("!escena ") {
        let nombre = m.sub_string(8);
        nombre.trim();
        escena(nombre);
    }
}
