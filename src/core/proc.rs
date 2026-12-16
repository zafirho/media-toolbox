//! Avvio di processi esterni senza finestre di console lampeggianti su Windows.

use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};

/// Crea un `Command` che su Windows non apre una finestra di console.
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c.stdin(Stdio::null());
    c
}

/// Esegue e restituisce (codice ok, stdout, stderr).
pub fn run_capture(program: &Path, args: &[String]) -> anyhow::Result<(bool, Vec<u8>, String)> {
    let out = command(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| {
            anyhow::anyhow!("{} {}: {e}", crate::tr!("Cannot start"), program.display())
        })?;
    Ok((
        out.status.success(),
        out.stdout,
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

/// Legge lo stderr di un processo in un thread separato (evita blocchi sui pipe pieni).
pub fn drain_stderr(child: &mut Child) -> std::thread::JoinHandle<String> {
    let err = child.stderr.take();
    std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut e) = err {
            let mut buf = Vec::new();
            let _ = e.read_to_end(&mut buf);
            s = String::from_utf8_lossy(&buf).into_owned();
        }
        s
    })
}

/// Ultime `n` righe non vuote di un testo (per i messaggi di errore).
pub fn tail(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = lines.len().saturating_sub(n);
    lines[start..].join("\n")
}

/// Apre un comando in una console VISIBILE (es. winget), per far vedere l'avanzamento.
pub fn open_in_console(cmdline: &str) -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // riga di comando passata cosi' com'e' (niente quoting automatico di Rust)
        Command::new("cmd")
            .raw_arg(format!("/C start \"Media Toolbox\" cmd /K {cmdline}"))
            .spawn()?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = cmdline;
        anyhow::bail!("Windows only")
    }
}

/// Mostra un file selezionato in Esplora risorse (o apre la cartella).
pub fn reveal(path: &Path) {
    #[cfg(windows)]
    {
        if path.is_file() {
            let _ = Command::new("explorer").arg("/select,").arg(path).spawn();
            return;
        }
    }
    let target = if path.is_file() {
        path.parent().unwrap_or(path)
    } else {
        path
    };
    let _ = open::that_detached(target);
}
