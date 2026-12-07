use super::to_plain_text;

#[test]
fn turns_the_reported_ordered_list_into_numbered_lines() {
    assert_eq!(
        to_plain_text("<ol><li>Na capa eu detesto…</li><li>A descrição deveria…</li></ol>"),
        "1. Na capa eu detesto…\n2. A descrição deveria…"
    );
}

#[test]
fn keeps_a_plain_first_paragraph_apart_from_the_list() {
    assert_eq!(
        to_plain_text(
            "Revisei a página do produto. <ol><li>Na capa eu detesto…</li><li>A descrição \
             deveria…</li></ol>"
        ),
        "Revisei a página do produto.\n\n1. Na capa eu detesto…\n2. A descrição deveria…"
    );
    assert_eq!(
        to_plain_text(
            "<p>Revisei a página do produto.</p>\n<ol>\n<li>Na capa eu detesto…</li>\n<li>A \
             descrição deveria…</li>\n</ol>\n<p>Obrigado.</p>"
        ),
        "Revisei a página do produto.\n\n1. Na capa eu detesto…\n2. A descrição \
         deveria…\n\nObrigado."
    );
}

#[test]
fn turns_unordered_and_nested_lists_into_dashes() {
    assert_eq!(
        to_plain_text("<ul><li>Um<ul><li>Dois</li></ul></li><li><p>Três</p></li></ul>"),
        "- Um\n  - Dois\n- Três"
    );
    assert_eq!(
        to_plain_text("<ol start=\"3\"><li>C</li><li>D</li></ol>"),
        "3. C\n4. D"
    );
}

#[test]
fn turns_paragraphs_and_breaks_into_newlines() {
    assert_eq!(
        to_plain_text("<p>Primeira linha<br>segunda linha<br/>terceira</p><p>Outro</p>"),
        "Primeira linha\nsegunda linha\nterceira\n\nOutro"
    );
}

#[test]
fn decodes_entities_and_keeps_curly_quotes() {
    assert_eq!(
        to_plain_text(
            "<p>Tom &amp; Jerry &quot;sim&quot; d&#39;água &lt;div&gt;&nbsp;fim “aspas” ‘simples’ \
             &rsquo; &#x41; &unknown;</p>"
        ),
        "Tom & Jerry \"sim\" d'água <div> fim “aspas” ‘simples’ ’ A &unknown;"
    );
}

#[test]
fn strips_other_tags_and_comments() {
    assert_eq!(
        to_plain_text("<p>Use <strong>sempre</strong> o <em>modo</em><!-- x --> escuro</p>"),
        "Use sempre o modo escuro"
    );
    assert_eq!(to_plain_text("<div>Um</div><div>Dois</div>"), "Um\n\nDois");
}

#[test]
fn leaves_text_without_tags_unchanged() {
    for text in [
        "",
        "Só uma frase.",
        "  espaços e\nquebras  ",
        "a < b e c > d",
        "Tom &amp; Jerry",
        "x <3 y",
        "<sem fechamento",
    ] {
        assert_eq!(to_plain_text(text), text);
    }
}
