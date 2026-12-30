use super::*;

/// A one-page PDF, 200 by 100 points, with a black square in its bottom left corner.
const SQUARE_PDF: &str = "%PDF-1.4
1 0 obj <</Type/Catalog/Pages 2 0 R>> endobj
2 0 obj <</Type/Pages/Kids[3 0 R]/Count 1>> endobj
3 0 obj <</Type/Page/Parent 2 0 R/MediaBox[0 0 200 100]/Contents 4 0 R/Resources<<>>>> endobj
4 0 obj <</Length 16>> stream
0 0 50 50 re f  
endstream endobj
trailer <</Root 1 0 R>>
";

#[test]
fn finds_the_pdf_a_url_points_at() {
    assert_eq!(
        pdf_path("file:///tmp/Relat%C3%B3rio%20final.PDF"),
        Some(PathBuf::from("/tmp/Relatório final.PDF"))
    );
    assert_eq!(pdf_path("file:///tmp/page.html"), None);
    assert_eq!(pdf_path("https://example.com/a.pdf"), None);
}

#[test]
fn draws_the_pages_of_a_pdf() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.pdf");
    std::fs::write(&path, SQUARE_PDF).unwrap();
    let document = PdfDocument::open(&path).unwrap();
    assert_eq!(document.page_sizes, [vec2f(200., 100.)]);

    let png = render_page(&document.pdf, 0, 2.).unwrap();
    let image = image::load_from_memory(&png).unwrap().to_rgb8();
    assert_eq!(image.dimensions(), (400, 200));
    assert_eq!(image.get_pixel(20, 180).0, [0, 0, 0]);
    assert_eq!(image.get_pixel(300, 50).0, [255, 255, 255]);
}

#[test]
fn says_why_a_file_cannot_be_shown() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.pdf");
    std::fs::write(&path, "not a pdf").unwrap();
    assert!(PdfDocument::open(&path).is_err());
    assert!(PdfDocument::open(&dir.path().join("missing.pdf")).is_err());
}
