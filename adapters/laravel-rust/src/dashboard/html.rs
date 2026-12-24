//! A small HTML writer. Tags, attribute names and fixed words are `'static`; everything else is
//! escaped, so a value from the data cannot become markup.

#[derive(Default)]
pub(crate) struct Html(String);

/// Attribute names are constants; values are escaped.
pub(crate) type Attributes<'a> = &'a [(&'static str, &'a str)];

impl Html {
    pub(crate) fn finish(self) -> String {
        self.0
    }

    /// Markup that is a constant of this program.
    pub(crate) fn raw(&mut self, constant: &'static str) {
        self.0.push_str(constant);
    }

    pub(crate) fn text(&mut self, value: &str) {
        for c in value.chars() {
            match c {
                '&' => self.0.push_str("&amp;"),
                '<' => self.0.push_str("&lt;"),
                '>' => self.0.push_str("&gt;"),
                '"' => self.0.push_str("&quot;"),
                '\'' => self.0.push_str("&#039;"),
                c => self.0.push(c),
            }
        }
    }

    /// The start tag alone, for elements that have no end.
    pub(crate) fn void(&mut self, tag: &'static str, attributes: Attributes) {
        self.0.push('<');
        self.0.push_str(tag);
        for (name, value) in attributes {
            self.0.push(' ');
            self.0.push_str(name);
            self.0.push_str("=\"");
            self.text(value);
            self.0.push('"');
        }
        self.0.push('>');
    }

    pub(crate) fn el(
        &mut self,
        tag: &'static str,
        attributes: Attributes,
        inner: impl FnOnce(&mut Self),
    ) {
        self.void(tag, attributes);
        // A parser drops a line break right after `<pre>`: one of ours, so none of the text's.
        if tag == "pre" {
            self.0.push('\n');
        }
        inner(self);
        self.0.push_str("</");
        self.0.push_str(tag);
        self.0.push('>');
    }

    /// An element with text in it.
    pub(crate) fn leaf(&mut self, tag: &'static str, attributes: Attributes, text: &str) {
        self.el(tag, attributes, |h| h.text(text));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_but_constants_is_escaped() {
        let hostile = "\"'><script>alert(1)</script>&";
        let mut h = Html::default();
        h.el("a", &[("href", hostile)], |h| h.text(hostile));
        h.leaf("pre", &[], "\nkept");
        let out = h.finish();
        let escaped = "&quot;&#039;&gt;&lt;script&gt;alert(1)&lt;/script&gt;&amp;";
        assert_eq!(
            out,
            format!("<a href=\"{escaped}\">{escaped}</a><pre>\n\nkept</pre>")
        );
    }
}
