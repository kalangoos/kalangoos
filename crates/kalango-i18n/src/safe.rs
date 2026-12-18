//! Text from elsewhere (the model, a page, a file, a connector, an argument of an action) as a screen or a terminal
//! shows it safely. One function for every place that shows it — the agent's engine and its command line, the shell,
//! the system approval screen — so what the person reads is what she approves.
//!
//! What is written out (`\u{202e}`) instead of drawn:
//! - control characters: an ESC or a CR repaints a terminal, a line break fakes another line of a question;
//! - the marks that reorder text (bidi): a path with U+202E shows reversed;
//! - the characters nothing draws (Unicode's Default_Ignorable_Code_Point, and the interlinear annotations): a value
//!   with zero-width spaces, tags (U+E0000…) or variation selectors carries more than what shows, up to a whole secret;
//! - the characters that draw only a blank other than the space (every other Unicode white space, and the braille
//!   blank U+2800): a tail of thin spaces after an address is a gap on the screen, and bits of a secret on the wire.

/// Whether a character steers a terminal, reorders the text around it, is not drawn at all or draws only a blank that
/// is not the space.
pub fn is_hidden(c: char) -> bool {
    c.is_control()
        || (c.is_whitespace() && c != ' ')
        || c == '\u{2800}'
        || matches!(c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}' | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}')
}

fn written(text: &str, keep: impl Fn(char) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if is_hidden(c) && !keep(c) {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

/// A value on one line: everything hidden is written out, a line break and a tab too.
pub fn safe_text(text: &str) -> String {
    written(text, |_| false)
}

/// A text of several lines (a diff, an excerpt, a command's output, a screen's sentence): its line breaks and tabs stay.
pub fn safe_lines(text: &str) -> String {
    written(text, |c| matches!(c, '\n' | '\t'))
}

/// Prose to read, never to approve (the agent's answer, its question): as `safe_lines`, and what prose is written with
/// stays — the joiners U+200C/U+200D and the two emoji selectors U+FE0E/U+FE0F of emoji and some scripts, and the two
/// no-break spaces U+00A0/U+202F of French typography (« … », a space before : ; ? !).
pub fn safe_prose(text: &str) -> String {
    written(text, |c| matches!(c, '\n' | '\t' | '\u{a0}' | '\u{202f}' | '\u{200c}' | '\u{200d}' | '\u{fe0e}' | '\u{fe0f}'))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each kind of hidden character, alone: none of them passes as it is, in a value or in a text of lines.
    #[test]
    fn nothing_hidden_is_shown_as_it_is() {
        for c in ['\u{1b}', '\r', '\u{7}', '\u{9b}', '\u{61c}', '\u{200e}', '\u{200f}', '\u{202e}', '\u{2066}', '\u{2028}', '\u{2029}',
            '\u{200b}', '\u{200c}', '\u{200d}', '\u{2060}', '\u{2064}', '\u{feff}', '\u{ad}', '\u{180e}', '\u{115f}', '\u{1160}', '\u{3164}', '\u{ffa0}',
            '\u{fe00}', '\u{fe0f}', '\u{e0001}', '\u{e0020}', '\u{e004b}', '\u{e007f}', '\u{e0100}', '\u{e01ef}', '\u{fff9}',
            // what draws only a blank: R5-2's seventeen
            '\u{a0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}',
            '\u{2009}', '\u{200a}', '\u{202f}', '\u{205f}', '\u{3000}', '\u{2800}',
            // and the other white space a value may carry
            '\u{b}', '\u{c}', '\u{85}'] {
            let t = format!("~/a{c}b");
            let code = format!("\\u{{{:x}}}", c as u32);
            assert_eq!(safe_text(&t), format!("~/a{code}b"));
            assert_eq!(safe_lines(&t), format!("~/a{code}b"));
        }
        assert_eq!(safe_text("a\nb\tc"), "a\\u{a}b\\u{9}c");
        assert_eq!(safe_lines("a\nb\tc"), "a\nb\tc");
        // what it wrote is not written again, and what a person reads stays as it is
        assert_eq!(safe_text(&safe_text("x\u{202e}")), safe_text("x\u{202e}"));
        for t in ["Configurações › Privacidade — “olá”", "日本語 العربية עברית", "🦎 ok", "a b c"] {
            assert_eq!(safe_text(t), t);
        }
        // the no-break space is a value's hidden gap (the address of R5-2), and a translation's typography
        assert_eq!(safe_text("https://ok.example/?q=oi\u{a0}\u{2009}\u{2800}"), "https://ok.example/?q=oi\\u{a0}\\u{2009}\\u{2800}");
    }

    /// The two no-break spaces are hidden for a value and for lines; only prose keeps them.
    #[test]
    fn only_prose_keeps_the_no_break_spaces() {
        assert_eq!((safe_text("a\u{a0}b"), safe_lines("a\u{202f}\nb")), ("a\\u{a0}b".to_string(), "a\\u{202f}\nb".to_string()));
        assert_eq!(safe_prose("oui\u{a0}!\u{202f}»"), "oui\u{a0}!\u{202f}»");
    }

    /// An answer keeps what emoji and some scripts need, and nothing else that is hidden.
    #[test]
    fn prose_keeps_the_joiners_and_nothing_else_hidden() {
        let t = "❤\u{fe0f} 👩\u{200d}💻 می\u{200c}خواهم\n\tfim «\u{a0}oui\u{a0}»\u{202f}!";
        assert_eq!(safe_prose(t), t);
        assert_eq!(safe_prose("a\u{e0041}\u{202e}\u{1b}\u{200b}\u{fe01}\u{2009}\u{3000}\u{2800}b"), "a\\u{e0041}\\u{202e}\\u{1b}\\u{200b}\\u{fe01}\\u{2009}\\u{3000}\\u{2800}b");
    }
}
