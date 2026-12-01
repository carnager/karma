//! Just enough XML for what routers send.

/// The contents of every `name` element, whatever its namespace prefix.
/// Elements of the same name inside each other aren't supported; nothing
/// looked for here nests.
pub(crate) fn elements<'a>(xml: &'a str, name: &str) -> Vec<&'a str> {
    let mut found = Vec::new();
    let mut rest = xml;
    while let Some((tag, after)) = next_tag(rest) {
        rest = after;
        if tag.ends_with('/') || local_name(tag) != Some(name) {
            continue;
        }
        let mut inner = after;
        let before = found.len();
        while let Some((end, behind)) = next_tag(inner) {
            if let Some(end) = end.strip_prefix('/')
                && local_name(end) == Some(name)
            {
                // Up to the "<" of the end tag.
                let len = after.len() - behind.len() - end.len() - "</>".len();
                found.push(&after[..len]);
                rest = behind;
                break;
            }
            inner = behind;
        }
        if found.len() == before {
            break; // never closed, and neither are any after it
        }
    }
    found
}

/// The unescaped text of the first `name` element.
pub(crate) fn text(xml: &str, name: &str) -> Option<String> {
    let text = elements(xml, name).first()?.trim();
    Some(
        text.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&"),
    )
}

/// What's between the next "<" and ">", and what follows.
fn next_tag(xml: &str) -> Option<(&str, &str)> {
    let start = xml.find('<')? + 1;
    let end = start + xml[start..].find('>')?;
    Some((&xml[start..end], &xml[end + 1..]))
}

fn local_name(tag: &str) -> Option<&str> {
    let name = tag.split(|c: char| c.is_whitespace() || c == '/').next()?;
    name.rsplit(':').next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_elements() {
        let xml = "<?xml version='1.0'?><a:root><s:item x='1'><n>1 &amp; 2</n></s:item>\
                   <item>\n b </item><empty/><item></item></a:root>";
        assert_eq!(elements(xml, "item"), ["<n>1 &amp; 2</n>", "\n b ", ""]);
        assert_eq!(text(xml, "n").as_deref(), Some("1 & 2"));
        assert_eq!(text(xml, "empty"), None);
        assert_eq!(text(xml, "missing"), None);
    }

    #[test]
    fn survives_garbage() {
        for xml in [
            "",
            "<",
            "<a",
            "<a>",
            "</a>",
            "<>",
            "a>b<c",
            "<a></b><ä>ü</ä>",
            "<a:>x</a:>",
        ] {
            elements(xml, "a");
            elements(xml, "ä");
            elements(xml, "");
        }
    }
}
