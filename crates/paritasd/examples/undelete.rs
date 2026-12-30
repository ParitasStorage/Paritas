//! Lists the deleted files on an XFS device or image, and writes them to a
//! folder: `undelete DEVICE [FOLDER]`; with `THOROUGH` set, from all free room. For tests.
use std::path::Path;

fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let thorough = std::env::var_os("THOROUGH").is_some();
    let mut disk = std::fs::File::open(&args[1])?;
    let files = paritasd::undelete::xfs::find(&mut disk, thorough, &mut |_| true)?;
    for f in &files {
        let name = f.path.clone().unwrap_or_else(|| "?".into());
        let kind = f.kind.as_deref().unwrap_or("-");
        println!(
            "{} {} {} {} {} {name}",
            f.inode, f.bytes, f.overwritten, f.cut, kind
        );
        if let Some(to) = args.get(2) {
            let mut out = std::fs::File::create(Path::new(to).join(f.inode.to_string()))?;
            paritasd::undelete::copy_out(&mut disk, f, &mut out, &mut || Ok(()))?;
        }
    }
    Ok(())
}
