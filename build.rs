// Incorpora nell'eseguibile Windows: icona, informazioni di versione e manifest
// (DPI per-monitor, percorsi lunghi, controlli comuni v6, nessun privilegio admin).
fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/app.manifest");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/icon.ico");
    res.set_manifest_file("assets/app.manifest");
    res.set("ProductName", "Media Toolbox");
    res.set(
        "FileDescription",
        "Media Toolbox - strumenti video, audio e file",
    );
    res.set("LegalCopyright", "Roberto Gennari");
    if let Err(e) = res.compile() {
        // Non blocchiamo la compilazione per l'icona: l'exe funziona lo stesso.
        println!("cargo:warning=Risorse Windows non incorporate: {e}");
    }
}
