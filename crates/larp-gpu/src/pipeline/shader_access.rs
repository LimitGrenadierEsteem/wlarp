//! Classify all guest memory writes in one decode and instruction scan.
use larp_shader::{NativeProgram, gfx10::{Encoding, decode}};

const BUFFER: u8 = 1;
const ADDRESS: u8 = 2;
const IMAGE: u8 = 4;
const ALL: u8 = BUFFER | ADDRESS | IMAGE;

fn classify(encoding: Encoding, name: Option<&str>) -> u8 {
    let memory_write = || name.is_none_or(|n| {
        (n.contains("store") || n.contains("atomic")) && !n.contains("scratch")
    });
    match encoding {
        Encoding::Mubuf | Encoding::Mtbuf if memory_write() => BUFFER,
        Encoding::Smem | Encoding::Flat | Encoding::Global if memory_write() => BUFFER | ADDRESS,
        Encoding::Sop1 if name.is_none_or(|n| matches!(n,"s_setpc_b64" | "s_swappc_b64")) => BUFFER | ADDRESS,
        Encoding::Mimg if name.is_none_or(|n| n.contains("store") || n.contains("atomic")) => IMAGE,
        _ => 0,
    }
}

fn classify_code(bytes: &[u8]) -> u8 {
    let Ok(code) = decode(bytes) else { return ALL; };
    let mut mask = 0;
    for i in &code {
        mask |= classify(i.encoding, i.name());
        if mask == ALL { break; }
    }
    mask
}

mod metadata;

pub(super) fn writes(programs: &[NativeProgram]) -> (bool,bool,bool) {
    let mut mask = if programs.is_empty() { ALL } else { 0 };
    for program in programs {
        mask |= metadata::lookup(&program.code);
        if mask == ALL { break; }
    }
    (mask & BUFFER != 0, mask & ADDRESS != 0, mask & IMAGE != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn matches_previous_conservative_write_rules() {
        for encoding in [Encoding::Mubuf, Encoding::Mtbuf, Encoding::Smem, Encoding::Flat,
            Encoding::Global, Encoding::Sop1, Encoding::Mimg] {
            for name in [None, Some("buffer_store_dword"), Some("flat_atomic_add"),
                Some("scratch_store_dword"), Some("image_atomic_add"), Some("s_setpc_b64"),
                Some("s_swappc_b64"), Some("s_mov_b32"), Some("buffer_load_dword")] {
                let write = name.is_none_or(|n| (n.contains("store") || n.contains("atomic")) && !n.contains("scratch"));
                let jump = name.is_none_or(|n| matches!(n,"s_setpc_b64" | "s_swappc_b64"));
                let buffer = match encoding {
                    Encoding::Mubuf | Encoding::Mtbuf | Encoding::Smem | Encoding::Flat | Encoding::Global => write,
                    Encoding::Sop1 => jump, _ => false,
                };
                let address = match encoding {
                    Encoding::Smem | Encoding::Flat | Encoding::Global => write,
                    Encoding::Sop1 => jump, _ => false,
                };
                let image = matches!(encoding,Encoding::Mimg) && name.is_none_or(|n| n.contains("store") || n.contains("atomic"));
                let expected = u8::from(buffer)*BUFFER | u8::from(address)*ADDRESS | u8::from(image)*IMAGE;
                assert_eq!(classify(encoding,name),expected);
            }
        }
        assert_eq!(writes(&[]),(true,true,true));
    }
}
