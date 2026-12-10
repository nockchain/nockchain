use nockvm::noun::{NounAllocator, D};
use nockvm_macros::tas;
use termimad::MadSkin;
use tracing::error;

use crate::nockapp::driver::{make_driver, IODriverFn};

fn is_unicode_bidi_control(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
    )
}

/// Strips terminal escape sequences (7-bit and 8-bit C1 CSI, OSC, DCS/APC/PM/SOS,
/// two-byte ESC), non-formatting control characters, and Unicode bidi overrides
/// before rendering untrusted markdown text.
pub fn sanitize_terminal_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                // CSI: ESC '[' params intermediates final-byte (0x40..=0x7E)
                Some('[') => {
                    chars.next();
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                // OSC: ESC ']' ... terminated by BEL, C1 ST (0x9C), or ST (ESC '\')
                Some(']') => {
                    chars.next();
                    while let Some(c) = chars.next() {
                        if c == '\x07' || c == '\u{009c}' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                // DCS/SOS/PM/APC string sequences terminated by C1 ST (0x9C) or ST (ESC '\')
                Some('P' | 'X' | '^' | '_') => {
                    chars.next();
                    while let Some(c) = chars.next() {
                        if c == '\u{009c}' {
                            break;
                        }
                        if c == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                // 2-byte ESC sequence (consume the next character if present)
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
            continue;
        }

        // 8-bit C1 CSI (0x9B) ... final-byte (0x40..=0x7E)
        if ch == '\u{009b}' {
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
            continue;
        }

        // 8-bit C1 OSC (0x9D) ... terminated by BEL, C1 ST (0x9C), or ST (ESC '\')
        if ch == '\u{009d}' {
            while let Some(c) = chars.next() {
                if c == '\x07' || c == '\u{009c}' {
                    break;
                }
                if c == '\x1b' && chars.peek() == Some(&'\\') {
                    chars.next();
                    break;
                }
            }
            continue;
        }

        // 8-bit C1 DCS/SOS/PM/APC ... terminated by C1 ST (0x9C) or ST (ESC '\')
        if matches!(ch, '\u{0090}' | '\u{0098}' | '\u{009e}' | '\u{009f}') {
            while let Some(c) = chars.next() {
                if c == '\u{009c}' {
                    break;
                }
                if c == '\x1b' && chars.peek() == Some(&'\\') {
                    chars.next();
                    break;
                }
            }
            continue;
        }

        if is_unicode_bidi_control(ch) {
            continue;
        }

        // Preserve newlines and horizontal tabs; strip C0, DEL, and C1 controls.
        let code = ch as u32;
        if ch == '\n'
            || ch == '\t'
            || (code >= 0x20 && code != 0x7f && !(0x80..=0x9f).contains(&code))
        {
            out.push(ch);
        }
    }

    out
}

pub fn markdown() -> IODriverFn {
    make_driver(|handle| async move {
        let skin = MadSkin::default_dark();

        loop {
            match handle.next_effect().await {
                Ok(effect) => {
                    let space = effect.noun_space();
                    let Ok(effect_cell) = unsafe { effect.root() }.in_space(&space).as_cell()
                    else {
                        continue;
                    };
                    if unsafe { effect_cell.head().noun().raw_equals(&D(tas!(b"markdown"))) } {
                        let markdown_text = effect_cell.tail().noun();

                        let text = if let Ok(atom) = markdown_text.in_space(&space).as_atom() {
                            String::from_utf8_lossy(&atom.to_bytes_until_nul()?).to_string()
                        } else {
                            error!("Failed to convert markdown text to string");
                            continue;
                        };
                        let sanitized = sanitize_terminal_text(&text);
                        tracing::debug!("Markdown text: {}", sanitized);

                        println!("{}", skin.term_text(&sanitized));
                    }
                }
                Err(e) => {
                    error!("Error in markdown driver: {:?}", e);
                    continue;
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::sanitize_terminal_text;

    #[test]
    fn sanitize_terminal_text_strips_ansi_csi_osc_c1_bidi_and_controls() {
        let raw = "Name: leg\x1b[2J\x1b[Hit\x1b]0;title\x07\r\n- Fee: 100\x08\x7f\u{009b}31m\u{009d}0;spoof\x07\u{202e}evil\u{2066}iso";
        let clean = sanitize_terminal_text(raw);
        assert_eq!(clean, "Name: legit\n- Fee: 100eviliso");
        assert!(!clean.contains('\x1b'));
        assert!(!clean.contains('\r'));
        assert!(!clean.contains('\x08'));
        assert!(!clean.contains('\u{009b}'));
        assert!(!clean.contains('\u{009d}'));
        assert!(!clean.contains('\u{202e}'));
        assert!(!clean.contains('\u{2066}'));
        assert!(!clean.contains("31m"));
        assert!(!clean.contains("spoof"));
    }
}
