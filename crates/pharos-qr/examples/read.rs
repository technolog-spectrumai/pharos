//! Print the text of the QR code in a picture:
//! `cargo run -p pharos-qr --features read --example read -- picture.png`

fn main() -> anyhow::Result<()> {
    let path = std::env::args().nth(1).ok_or_else(|| anyhow::anyhow!("give a picture file"))?;
    println!("{}", pharos_qr::read_image(&std::fs::read(path)?)?);
    Ok(())
}
