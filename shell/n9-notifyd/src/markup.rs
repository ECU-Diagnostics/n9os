//! Вычистка pango-подобной разметки из тела уведомления в простой текст.

pub fn strip(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    // Нет ни одного '>' правее — искать закрытие у следующих '<' бессмысленно (иначе O(n^2)).
    let mut no_close = false;
    while i < chars.len() {
        let c = chars[i];
        if c == '<' && !no_close && i + 1 < chars.len() && (chars[i + 1].is_ascii_alphabetic() || chars[i + 1] == '/') {
            if let Some(rel) = chars[i..].iter().position(|&x| x == '>') {
                let tag: String = chars[i + 1..i + rel].iter().collect();
                let name: String = tag
                    .trim_start_matches('/')
                    .chars()
                    .take_while(|x| x.is_ascii_alphanumeric())
                    .collect::<String>()
                    .to_ascii_lowercase();
                if name == "br" {
                    out.push('\n');
                }
                i += rel + 1;
                continue;
            }
            no_close = true;
        }
        out.push(c);
        i += 1;
    }
    decode_entities(&out)
}

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        let tail = &rest[p..];
        if let Some(e) = tail.find(';').filter(|&e| e <= 10) {
            let ent = &tail[1..e];
            let rep = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32)
                }
                _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
                _ => None,
            };
            if let Some(ch) = rep {
                out.push(ch);
                rest = &tail[e + 1..];
                continue;
            }
        }
        out.push('&');
        rest = &tail[1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::strip;
    #[test]
    fn basic() {
        assert_eq!(strip("<b>Привет</b> <i>мир</i>"), "Привет мир");
        assert_eq!(strip("a<br/>b"), "a\nb");
        assert_eq!(strip("<a href=\"http://x\">link</a> &amp; &lt;tag&gt; &#65;&#x42;"), "link & <tag> AB");
        assert_eq!(strip("1 < 2 and 3 > 2"), "1 < 2 and 3 > 2");
        assert_eq!(strip("AT&T; &unknown; &"), "AT&T; &unknown; &");
        assert_eq!(strip("<img src=\"x.png\" alt=\"y\"/>text"), "text");
    }

    #[test]
    fn nested_tags_and_broken_entities() {
        assert_eq!(strip("<b>a<i>b<u>c</u></i></b>"), "abc");
        assert_eq!(strip("<div><p>x<br><b>y</b></p></div>"), "x\ny");
        assert_eq!(strip("<b>&amp;<i>x</i></b>"), "&x");
        assert_eq!(strip("<BR />z"), "\nz");
        // теги не исполняются: скрипт вычищается, экранированный остаётся текстом
        assert_eq!(strip("<script>alert(1)</script>"), "alert(1)");
        assert_eq!(strip("&lt;b&gt;x&lt;/b&gt;"), "<b>x</b>");
        // нечётная (без ';') и битая сущность — как текст, без паники и подмены
        assert_eq!(strip("a&ampb"), "a&ampb");
        assert_eq!(strip("&#xZZ; &#; &#x; &;"), "&#xZZ; &#; &#x; &;");
        assert_eq!(strip("&#x110000;"), "&#x110000;");
        assert_eq!(strip("&#xD800;"), "&#xD800;");
        assert_eq!(strip("&#xZZ;&amp;"), "&#xZZ;&");
    }
}
