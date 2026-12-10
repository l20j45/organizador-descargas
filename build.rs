fn main() {
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() {
        winresource::WindowsResource::new()
            .set_icon("icon.ico")
            .set("FileDescription", "Organizador de Descargas")
            .set("ProductName", "Organizador de Descargas")
            .compile()
            .expect("No se pudo compilar el recurso de icono de Windows");
    }
}
