//! 轻量 HTML/XML 实体解码（支持数字十进制/十六进制与常用命名实体）。

use std::borrow::Cow;

/// 解码常见 HTML/XML 字符实体；未识别的 `&...;` 序列保持原样。
pub(crate) fn decode_html_entities(input: &str) -> Cow<'_, str> {
    if !input.contains('&') {
        return Cow::Borrowed(input);
    }

    let bytes = input.as_bytes();
    let mut out: Option<String> = None;
    let mut copied_until = 0;
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] != b'&' {
            i += 1;
            continue;
        }
        let Some((end_exclusive, replacement)) = parse_entity(input, i) else {
            i += 1;
            continue;
        };
        let buf = out.get_or_insert_with(|| String::with_capacity(input.len()));
        buf.push_str(&input[copied_until..i]);
        match replacement {
            Replacement::Char(ch) => buf.push(ch),
            Replacement::Str(text) => buf.push_str(text),
        }
        copied_until = end_exclusive;
        i = end_exclusive;
    }

    match out {
        Some(mut buf) => {
            buf.push_str(&input[copied_until..]);
            Cow::Owned(buf)
        }
        None => Cow::Borrowed(input),
    }
}

enum Replacement {
    Char(char),
    Str(&'static str),
}

fn parse_entity(input: &str, amp_idx: usize) -> Option<(usize, Replacement)> {
    let rest = &input[amp_idx + 1..];
    let semi_rel = rest.find(';')?;
    if semi_rel == 0 || semi_rel > 16 {
        return None;
    }
    let body = &rest[..semi_rel];
    if body.contains('&') {
        return None;
    }
    let end_exclusive = amp_idx + 1 + semi_rel + 1;

    if let Some(num) = body.strip_prefix('#') {
        let code = if let Some(hex) = num.strip_prefix(['x', 'X']) {
            if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            u32::from_str_radix(hex, 16).ok()?
        } else {
            if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            num.parse::<u32>().ok()?
        };
        let ch = char::from_u32(code)?;
        return Some((end_exclusive, Replacement::Char(ch)));
    }

    if !body.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    let idx = NAMED_ENTITIES
        .binary_search_by_key(&body, |(name, _)| *name)
        .ok()?;
    Some((end_exclusive, Replacement::Str(NAMED_ENTITIES[idx].1)))
}

/// 严格按 ASCII 字典序排列（`'A'..'Z'` < `'a'..'z'`），供二分查找。
const NAMED_ENTITIES: &[(&str, &str)] = &[
    ("AElig", "Æ"),
    ("Aacute", "Á"),
    ("Acirc", "Â"),
    ("Agrave", "À"),
    ("Aring", "Å"),
    ("Atilde", "Ã"),
    ("Auml", "Ä"),
    ("Ccedil", "Ç"),
    ("Eacute", "É"),
    ("Ecirc", "Ê"),
    ("Egrave", "È"),
    ("Euml", "Ë"),
    ("Iacute", "Í"),
    ("Icirc", "Î"),
    ("Igrave", "Ì"),
    ("Iuml", "Ï"),
    ("Ntilde", "Ñ"),
    ("Oacute", "Ó"),
    ("Ocirc", "Ô"),
    ("Ograve", "Ò"),
    ("Oslash", "Ø"),
    ("Otilde", "Õ"),
    ("Ouml", "Ö"),
    ("Prime", "″"),
    ("Uacute", "Ú"),
    ("Ucirc", "Û"),
    ("Ugrave", "Ù"),
    ("Uuml", "Ü"),
    ("Yacute", "Ý"),
    ("aacute", "á"),
    ("acirc", "â"),
    ("acute", "´"),
    ("aelig", "æ"),
    ("agrave", "à"),
    ("amp", "&"),
    ("apos", "'"),
    ("aring", "å"),
    ("atilde", "ã"),
    ("auml", "ä"),
    ("brvbar", "¦"),
    ("bull", "•"),
    ("ccedil", "ç"),
    ("cedil", "¸"),
    ("cent", "¢"),
    ("clubs", "♣"),
    ("copy", "©"),
    ("curren", "¤"),
    ("darr", "↓"),
    ("deg", "°"),
    ("diams", "♦"),
    ("divide", "÷"),
    ("eacute", "é"),
    ("ecirc", "ê"),
    ("egrave", "è"),
    ("emsp", "\u{2003}"),
    ("ensp", "\u{2002}"),
    ("euml", "ë"),
    ("euro", "€"),
    ("frac12", "½"),
    ("frac14", "¼"),
    ("frac34", "¾"),
    ("ge", "≥"),
    ("gt", ">"),
    ("harr", "↔"),
    ("hearts", "♥"),
    ("hellip", "…"),
    ("iacute", "í"),
    ("icirc", "î"),
    ("iexcl", "¡"),
    ("igrave", "ì"),
    ("infin", "∞"),
    ("iquest", "¿"),
    ("iuml", "ï"),
    ("laquo", "«"),
    ("larr", "←"),
    ("ldquo", "“"),
    ("le", "≤"),
    ("lowast", "∗"),
    ("lsquo", "‘"),
    ("lt", "<"),
    ("macr", "¯"),
    ("mdash", "—"),
    ("micro", "µ"),
    ("middot", "·"),
    ("minus", "−"),
    ("nbsp", "\u{00A0}"),
    ("ndash", "–"),
    ("ne", "≠"),
    ("not", "¬"),
    ("ntilde", "ñ"),
    ("oacute", "ó"),
    ("ocirc", "ô"),
    ("ograve", "ò"),
    ("ordf", "ª"),
    ("ordm", "º"),
    ("oslash", "ø"),
    ("otilde", "õ"),
    ("ouml", "ö"),
    ("para", "¶"),
    ("plusmn", "±"),
    ("pound", "£"),
    ("prime", "′"),
    ("quot", "\""),
    ("radic", "√"),
    ("raquo", "»"),
    ("rarr", "→"),
    ("rdquo", "”"),
    ("reg", "®"),
    ("rsquo", "’"),
    ("sect", "§"),
    ("shy", "\u{00AD}"),
    ("spades", "♠"),
    ("sup1", "¹"),
    ("sup2", "²"),
    ("sup3", "³"),
    ("szlig", "ß"),
    ("thinsp", "\u{2009}"),
    ("times", "×"),
    ("trade", "™"),
    ("uacute", "ú"),
    ("uarr", "↑"),
    ("ucirc", "û"),
    ("ugrave", "ù"),
    ("uml", "¨"),
    ("uuml", "ü"),
    ("yacute", "ý"),
    ("yen", "¥"),
    ("yuml", "ÿ"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entity_table_is_strictly_sorted() {
        for pair in NAMED_ENTITIES.windows(2) {
            assert!(
                pair[0].0 < pair[1].0,
                "entity table out of order: {:?} >= {:?}",
                pair[0].0,
                pair[1].0
            );
        }
    }

    #[test]
    fn borrows_when_nothing_decodes() {
        assert!(matches!(
            decode_html_entities("plain text"),
            Cow::Borrowed(_)
        ));
        assert!(matches!(
            decode_html_entities("R&B &unknown; &#99999999; &bad name;"),
            Cow::Borrowed(_)
        ));
        assert_eq!(decode_html_entities("&unknown;"), "&unknown;");
    }

    #[test]
    fn decodes_xml_numeric_and_named_entities() {
        assert_eq!(
            decode_html_entities("A&amp;B &lt;C&gt; &quot;D&quot; &apos;E&apos;"),
            "A&B <C> \"D\" 'E'"
        );
        assert_eq!(decode_html_entities("&#65; &#x2019; &#X1F600;"), "A ’ 😀");
        assert_eq!(
            decode_html_entities("&ldquo;caf&eacute;&rdquo; &mdash; &copy;2026 &hearts; &euro;5"),
            "“café” — ©2026 ♥ €5"
        );
        assert_eq!(decode_html_entities("&amp;lt; &&amp;"), "&lt; &&");
        assert_eq!(
            decode_html_entities("&#xD800; &#; &#x;"),
            "&#xD800; &#; &#x;"
        );
        assert_eq!(
            decode_html_entities("&Aacute;&agrave;&ntilde;&uuml;&ouml;&auml;&ccedil;&nbsp;!"),
            "Áàñüöäç\u{00A0}!"
        );
    }
}
