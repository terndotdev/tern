//! Own mode's document text extraction (`tern_server_assets::document`) against upstream's
//! `documentTextWorker.ts` across all nine supported document extensions (`docx`, `xlsx`, `pptx`,
//! `odt`, `ods`, `odp`, `rtf`, `epub`, `ipynb`).
//!
//! `differential` generates documents of every extension, runs upstream's worker
//! (`apps/server/src/bin.ts __document-text`) and own mode's `DocumentText::ensure` on each, and
//! compares their extracted text byte for byte:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> [TERN_RECORD=1] \
//!   cargo test -p tern-server --test own_documents -- --ignored differential --nocapture
//! ```
//!
//! `TERN_RECORD=1` records upstream's extracted text into `fixtures/own-documents.json`;
//! `own_mode_matches_the_recorded_upstream` runs in every test run without upstream or Node and
//! compares own mode's output against that recording.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use tern_server_assets::document::DocumentText;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/own-documents.json"
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Recorded {
    name: String,
    extension: String,
    text: Option<String>,
}

struct Case {
    name: &'static str,
    extension: &'static str,
    bytes: Vec<u8>,
}

fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }
    cursor.into_inner()
}

fn utf16le_with_bom(text: &str) -> Vec<u8> {
    let mut out = vec![0xff, 0xfe];
    for unit in text.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

fn build_cases() -> Vec<Case> {
    let mut cases = Vec::new();

    // 1. DOCX: styles (localized heading, outlineLvl, vanish toggle), footnotes, tables with
    //    gridBefore/gridSpan/vMerge/hMerge, tracked deletions, hidden drawing, AlternateContent,
    //    ruby annotation, text box, UTF-16LE XML part.
    let docx = make_zip(&[
        (
            "_rels/.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>"#,
        ),
        (
            "word/_rels/document.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdStyles" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
  <Relationship Id="rIdFootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/>
</Relationships>"#,
        ),
        (
            "word/styles.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:style w:type="paragraph" w:styleId="LocH2">
    <w:name w:val="heading 2"/>
  </w:style>
  <w:style w:type="paragraph" w:styleId="OutlineH3">
    <w:pPr><w:outlineLvl w:val="2"/></w:pPr>
  </w:style>
  <w:style w:type="character" w:styleId="HiddenChar">
    <w:rPr><w:vanish/></w:rPr>
  </w:style>
</w:styles>"#,
        ),
        (
            "word/footnotes.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:footnote w:id="1">
    <w:p><w:r><w:t>Footnote body text</w:t></w:r></w:p>
  </w:footnote>
</w:footnotes>"#,
        ),
        (
            "word/document.xml",
            &utf16le_with_bom(
                r#"<?xml version="1.0" encoding="UTF-16"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
            xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006">
  <w:body>
    <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Main Title</w:t></w:r></w:p>
    <w:p><w:pPr><w:pStyle w:val="LocH2"/></w:pPr><w:r><w:t>Localized Section</w:t></w:r></w:p>
    <w:p><w:pPr><w:pStyle w:val="OutlineH3"/></w:pPr><w:r><w:t>Outline Subsection</w:t></w:r></w:p>
    <w:p>
      <w:r><w:t>Hello</w:t></w:r>
      <w:r><w:noBreakHyphen/></w:r>
      <w:r><w:t>world</w:t></w:r>
      <w:r><w:footnoteReference w:id="1"/></w:r>
      <w:r><w:rPr><w:vanish/></w:rPr><w:t>DIRECT_HIDDEN</w:t></w:r>
      <w:r><w:rPr><w:rStyle w:val="HiddenChar"/></w:rPr><w:t>STYLE_HIDDEN</w:t></w:r>
      <w:del><w:r><w:delText>DELETED</w:delText></w:r></w:del>
    </w:p>
    <w:p>
      <w:ruby>
        <w:rt><w:r><w:t>かんじ</w:t></w:r></w:rt>
        <w:rubyBase><w:r><w:t>漢字</w:t></w:r></w:rubyBase>
      </w:ruby>
      <mc:AlternateContent>
        <mc:Choice Requires="wps"><w:r><w:t> ChoiceText</w:t></w:r></mc:Choice>
        <mc:Fallback><w:r><w:t> FallbackText</w:t></w:r></mc:Fallback>
      </mc:AlternateContent>
      <w:drawing>
        <wp:inline>
          <wp:docPr id="1" name="HiddenPic" hidden="1"/>
          <w:txbxContent><w:p><w:r><w:t>HIDDEN_BOX</w:t></w:r></w:p></w:txbxContent>
        </wp:inline>
      </w:drawing>
    </w:p>
    <w:tbl>
      <w:tr>
        <w:tc><w:tcPr><w:vMerge w:val="restart"/></w:tcPr><w:p><w:r><w:t>MergedV</w:t></w:r></w:p></w:tc>
        <w:tc><w:tcPr><w:gridSpan w:val="2"/></w:tcPr><w:p><w:r><w:t>SpanTwo</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:tc><w:tcPr><w:vMerge/></w:tcPr><w:p><w:r><w:t>CoveredV</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>ColB</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>ColC</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:trPr><w:gridBefore w:val="1"/></w:trPr>
        <w:tc><w:p><w:r><w:t>AfterSkip</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#,
            ),
        ),
    ]);
    cases.push(Case {
        name: "sample-docx",
        extension: ".docx",
        bytes: docx,
    });

    // 2. XLSX: sharedStrings with ST_Xstring escapes & surrogate pair, inlineStr, bool, custom numFmt,
    //    formula fallback, sparse columns, date1904.
    let xlsx = make_zip(&[
        (
            "xl/workbook.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <workbookPr date1904="1"/>
  <sheets>
    <sheet name="Data_x0020_1" sheetId="1" r:id="rId1"/>
  </sheets>
</workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#,
        ),
        (
            "xl/styles.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <numFmts count="1">
    <numFmt numFmtId="164" formatCode="yyyy-mm-dd"/>
  </numFmts>
  <cellXfs count="2">
    <xf numFmtId="0"/>
    <xf numFmtId="164"/>
  </cellXfs>
</styleSheet>"#,
        ),
        (
            "xl/sharedStrings.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="2" uniqueCount="2">
  <si><t>Line1_x000A_Line2 _x005F_x000A_ _xD83D__xDE00_</t></si>
  <si><t>SharedTwo</t></si>
</sst>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="s"><v>0</v></c>
      <c r="C1" t="inlineStr"><is><t>InlineVal</t></is></c>
    </row>
    <row r="2">
      <c r="A2" t="b"><v>1</v></c>
      <c r="B2" s="1"><v>45000</v></c>
      <c r="C2"><f>SUM(A1:B1)</f></c>
    </row>
  </sheetData>
</worksheet>"#,
        ),
    ]);
    cases.push(Case {
        name: "sample-xlsx",
        extension: ".xlsx",
        bytes: xlsx,
    });

    // 3. PPTX: two slides, hidden shape, timing skipped, table with hMerge, speaker notes with
    //    placeholders filtered out.
    let pptx = make_zip(&[
        (
            "ppt/presentation.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
                xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:sldIdLst>
    <p:sldId id="256" r:id="rId1"/>
    <p:sldId id="257" r:id="rId2"/>
  </p:sldIdLst>
</p:presentation>"#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml"/>
</Relationships>"#,
        ),
        (
            "ppt/slides/slide1.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <p:cSld>
    <p:spTree>
      <p:sp>
        <p:nvSpPr><p:cNvPr id="2" name="Title"/></p:nvSpPr>
        <p:txBody><a:p><a:r><a:t>Slide One Title</a:t></a:r></a:p></p:txBody>
      </p:sp>
      <p:sp>
        <p:nvSpPr><p:cNvPr id="3" name="Hidden" hidden="1"/></p:nvSpPr>
        <p:txBody><a:p><a:r><a:t>SHOULD_NOT_APPEAR</a:t></a:r></a:p></p:txBody>
      </p:sp>
    </p:spTree>
  </p:cSld>
  <p:timing><p:tnLst><p:par><a:t>TIMING_IGNORED</a:t></p:par></p:tnLst></p:timing>
</p:sld>"#,
        ),
        (
            "ppt/slides/_rels/slide1.xml.rels",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdNotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide1.xml"/>
</Relationships>"#,
        ),
        (
            "ppt/notesSlides/notesSlide1.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<p:notes xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
         xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <p:cSld>
    <p:spTree>
      <p:sp>
        <p:nvSpPr><p:cNvPr id="2" name="SlideNum"/><p:nvPr><p:ph type="sldNum"/></p:nvPr></p:nvSpPr>
        <p:txBody><a:p><a:r><a:t>1</a:t></a:r></a:p></p:txBody>
      </p:sp>
      <p:sp>
        <p:nvSpPr><p:cNvPr id="3" name="NotesBody"/><p:nvPr><p:ph type="body"/></p:nvPr></p:nvSpPr>
        <p:txBody><a:p><a:r><a:t>Presenter notes for slide one.</a:t></a:r></a:p></p:txBody>
      </p:sp>
    </p:spTree>
  </p:cSld>
</p:notes>"#,
        ),
        (
            "ppt/slides/slide2.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
       xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <p:cSld>
    <p:spTree>
      <p:graphicFrame>
        <p:nvGraphicFramePr><p:cNvPr id="4" name="Table"/></p:nvGraphicFramePr>
        <a:graphic><a:graphicData><a:tbl>
          <a:tr>
            <a:tc><a:txBody><a:p><a:r><a:t>Key</a:t></a:r></a:p></a:txBody></a:tc>
            <a:tc hMerge="1"><a:txBody><a:p><a:r><a:t>Covered</a:t></a:r></a:p></a:txBody></a:tc>
            <a:tc><a:txBody><a:p><a:r><a:t>Value</a:t></a:r></a:p></a:txBody></a:tc>
          </a:tr>
        </a:tbl></a:graphicData></a:graphic>
      </p:graphicFrame>
    </p:spTree>
  </p:cSld>
</p:sld>"#,
        ),
    ]);
    cases.push(Case {
        name: "sample-pptx",
        extension: ".pptx",
        bytes: pptx,
    });

    // 4. ODT: styles.xml hidden style, ODF whitespace collapsing + <text:s>, footnotes, ruby,
    //    hidden paragraph, hidden section, drawing alt text, annotation skipped.
    let odt = make_zip(&[
        (
            "styles.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-styles
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
  <office:styles>
    <style:style style:name="HiddenSpan" style:family="text">
      <style:text-properties text:display="none"/>
    </style:style>
    <style:style style:name="ShownSpan" style:family="text">
      <style:text-properties text:display="true"/>
    </style:style>
  </office:styles>
</office:document-styles>"#,
        ),
        (
            "content.xml",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
  xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0">
  <office:body>
    <office:text>
      <text:h text:outline-level="1">ODT   Heading</text:h>
      <text:p>  Collapsed   spaces<text:s text:c="2"/>kept<text:tab/>tabbed<text:span text:style-name="HiddenSpan">INVISIBLE<text:span text:style-name="ShownSpan"> REVEALED</text:span></text:span><office:annotation><text:p>Comment</text:p></office:annotation></text:p>
      <text:p><text:hidden-paragraph text:is-hidden="true"/>Hidden paragraph text</text:p>
      <text:section text:display="none"><text:p>Hidden section text</text:p></text:section>
      <text:p>See<text:note><text:note-citation>1</text:note-citation><text:note-body><text:p>ODT note body</text:p></text:note-body></text:note> and <text:ruby><text:ruby-base>東京</text:ruby-base><text:ruby-text>とうきょう</text:ruby-text></text:ruby>.</text:p>
      <text:p>Before<draw:frame text:anchor-type="as-char"><svg:title>Diagram</svg:title><svg:desc>flow</svg:desc></draw:frame>after.</text:p>
      <table:table>
        <table:table-row>
          <table:table-cell><text:p>A1</text:p></table:table-cell>
          <table:table-cell table:number-columns-repeated="2"><text:p>Rep</text:p></table:table-cell>
        </table:table-row>
      </table:table>
    </office:text>
  </office:body>
</office:document-content>"#
                .as_bytes(),
        ),
    ]);
    cases.push(Case {
        name: "sample-odt",
        extension: ".odt",
        bytes: odt,
    });

    // 5. ODS: sheets, office:value-type fallbacks (currency, percentage, date, bool), repeated rows,
    //    drawing in cell ignored.
    let ods = make_zip(&[(
        "content.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"
  xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0">
  <office:body>
    <office:spreadsheet>
      <table:table table:name="Budget">
        <table:table-row>
          <table:table-cell office:value-type="string"><text:p>Item</text:p></table:table-cell>
          <table:table-cell office:value-type="currency" office:value="42.5" office:currency="USD"/>
          <table:table-cell office:value-type="percentage" office:value="0.25"/>
          <table:table-cell office:value-type="boolean" office:boolean-value="true"/>
        </table:table-row>
        <table:table-row table:number-rows-repeated="2">
          <table:table-cell office:value-type="date" office:date-value="2026-12-06"><draw:frame><text:p>IGNORED_DRAW</text:p></draw:frame></table:table-cell>
          <table:table-cell office:value-type="void"/>
        </table:table-row>
      </table:table>
    </office:spreadsheet>
  </office:body>
</office:document-content>"#,
    )]);
    cases.push(Case {
        name: "sample-ods",
        extension: ".ods",
        bytes: ods,
    });

    // 6. ODP: slide + notes + skipped page-thumbnail + hidden drawooo object.
    let odp = make_zip(&[(
        "content.xml",
        br#"<?xml version="1.0" encoding="UTF-8"?>
<office:document-content
  xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
  xmlns:draw="urn:oasis:names:tc:opendocument:xmlns:drawing:1.0"
  xmlns:drawooo="http://openoffice.org/2010/draw"
  xmlns:presentation="urn:oasis:names:tc:opendocument:xmlns:presentation:1.0"
  xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
  <office:body>
    <office:presentation>
      <draw:page draw:name="page1">
        <draw:frame><draw:text-box><text:p>ODP Slide One</text:p></draw:text-box></draw:frame>
        <draw:frame drawooo:display="none"><draw:text-box><text:p>HIDDEN_OOO</text:p></draw:text-box></draw:frame>
        <presentation:notes>
          <draw:page-thumbnail><text:p>THUMBNAIL_SKIPPED</text:p></draw:page-thumbnail>
          <draw:frame><draw:text-box><text:p>ODP speaker note.</text:p></draw:text-box></draw:frame>
        </presentation:notes>
      </draw:page>
    </office:presentation>
  </office:body>
</office:document-content>"#,
    )]);
    cases.push(Case {
        name: "sample-odp",
        extension: ".odp",
        bytes: odp,
    });

    // 7. RTF: code pages, font charset (EUC-KR), \u with surrogate pair emoji, \upr/\ud, symbols,
    //    footnotes, tables with \nestcell, \deleted, \v, \plain, \bin, skipped destinations.
    let mut rtf_bytes: Vec<u8> = Vec::new();
    rtf_bytes.extend_from_slice(
        br"{\rtf1\ansi\ansicpg1252\deff0{\fonttbl{\f0 Arial;}{\f1\fcharset129 Batang;}}{\info{\author Secret}}Hello\~world\emdash caf\'e9 ",
    );
    // Korean "한글" in EUC-KR (\c7\d1\b1\db) under \f1, then \plain back to \f0.
    rtf_bytes.extend_from_slice(br"{\f1 \'c7\'d1\'b1\'db}\plain ");
    // Surrogate pair U+1F600 (0xD83D = -10179, 0xDE00 = -8696) with \uc1 fallback '?'
    rtf_bytes.extend_from_slice(br"\uc1\u-10179?\u-8696? ");
    // \upr with ANSI fallback and \*\ud Unicode destination
    rtf_bytes.extend_from_slice(br"{\upr{ANSI_FALLBACK}{\*\ud UnicodeDest}}");
    // Footnote, deleted, hidden, \bin4XXXX, and table with \nestcell
    rtf_bytes.extend_from_slice(
        br"{\footnote Note text.}{\deleted Gone}{\v Secret}\bin4XXXX\par\intbl Cell1\nestcell Cell2\cell Col2\row}",
    );
    cases.push(Case {
        name: "sample-rtf",
        extension: ".rtf",
        bytes: rtf_bytes,
    });

    // 8. EPUB: container.xml, OPF spine, HTML5 entities, tfoot before tbody with rowspan/colspan,
    //    ruby with and without rp, img alt, hidden vs until-found, inline display:none !important,
    //    MathML semantics, template, pre, lists.
    let epub = make_zip(&[
        (
            "META-INF/container.xml",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#,
        ),
        (
            "OEBPS/content.opf",
            br#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <manifest>
    <item id="ch1" href="text/ch1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="ch1"/>
  </spine>
</package>"#,
        ),
        (
            "OEBPS/text/ch1.xhtml",
            r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:m="http://www.w3.org/1998/Math/MathML">
  <head><title>Ignored Title</title></head>
  <body>
    <h1>Chapter One</h1>
    <p>Text&nbsp;with&mdash;entities&hellip; <img alt="Icon"/>next</p>
    <p><ruby>漢<rt>かん</rt></ruby> and <ruby>字<rp>(</rp><rt>じ</rt><rp>)</rp></ruby></p>
    <p hidden="hidden">HIDDEN_ATTR</p>
    <p hidden="until-found">UNTIL_FOUND_VISIBLE</p>
    <p style="color: red; display: none !important">STYLE_HIDDEN</p>
    <template><p>TEMPLATE_HIDDEN</p></template>
    <m:math><m:semantics><m:mi>x</m:mi><m:annotation>ignored_tex</m:annotation></m:semantics></m:math>
    <table>
      <tfoot><tr><td>Foot1</td><td>Foot2</td></tr></tfoot>
      <tbody>
        <tr><td rowspan="2">SpanRow</td><td>R1C2</td></tr>
        <tr><td>R2C2</td></tr>
      </tbody>
    </table>
    <pre>code  line</pre>
    <ul><li>Item A</li><li>Item B</li></ul>
  </body>
</html>"#
                .as_bytes(),
        ),
    ]);
    cases.push(Case {
        name: "sample-epub",
        extension: ".epub",
        bytes: epub,
    });

    // 9. IPYNB: code/markdown/raw cells, merged stdout streams with ANSI & \r progress bar &
    //    erase-in-line, text/markdown fallback when text/plain is blank, error with traceback.
    let ipynb = serde_json::json!({
        "cells": [
            {
                "cell_type": "markdown",
                "source": ["# Notebook Title\n", "Summary line."]
            },
            {
                "cell_type": "code",
                "source": ["for i in range(2):\n", "    print(i)\n"],
                "outputs": [
                    {
                        "output_type": "stream",
                        "name": "stdout",
                        "text": ["\u{001b}[32mLoading 50%\rDone\u{001b}[0m\n"]
                    },
                    {
                        "output_type": "stream",
                        "name": "stdout",
                        "text": ["abcde\u{001b}[3D\u{001b}[K!\n"]
                    },
                    {
                        "output_type": "display_data",
                        "data": {
                            "text/plain": ["   "],
                            "text/markdown": ["**bold fallback**"]
                        }
                    },
                    {
                        "output_type": "error",
                        "ename": "ValueError",
                        "evalue": "bad input",
                        "traceback": ["\u{001b}[31mTraceback line\u{001b}[0m"]
                    }
                ]
            },
            {
                "cell_type": "raw",
                "source": "raw block",
                "outputs": [
                    {
                        "output_type": "stream",
                        "name": "stdout",
                        "text": ["   \n"]
                    }
                ]
            }
        ]
    });
    cases.push(Case {
        name: "sample-ipynb",
        extension: ".ipynb",
        bytes: serde_json::to_vec_pretty(&ipynb).unwrap(),
    });

    // 10. Invalid document (corrupted RTF) must be refused by both.
    cases.push(Case {
        name: "invalid-rtf",
        extension: ".rtf",
        bytes: b"not an rtf file".to_vec(),
    });

    cases
}

fn run_upstream_worker(
    node: &Path,
    checkout: &Path,
    path: &Path,
    extension: &str,
) -> Option<String> {
    let bin = checkout.join("apps/server/src/bin.ts");
    let output = Command::new(node)
        .current_dir(checkout)
        .arg(&bin)
        .arg("__document-text")
        .arg(path)
        .arg(extension)
        .output()
        .expect("node runs upstream document worker");
    if output.status.success() {
        Some(String::from_utf8(output.stdout).expect("upstream worker writes UTF-8"))
    } else if output.status.code() == Some(2) {
        None
    } else {
        panic!(
            "upstream worker exited unexpectedly ({:?}): {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

async fn run_own(dir: &Path, cases: &[Case]) -> Vec<Recorded> {
    let docs = DocumentText::new();
    let mut results = Vec::with_capacity(cases.len());
    for case in cases {
        let path = dir.join(format!("{}{}", case.name, case.extension));
        std::fs::write(&path, &case.bytes).unwrap();
        let text = docs
            .ensure(path.to_str().unwrap())
            .await
            .map(|sidecar| std::fs::read_to_string(sidecar).unwrap());
        results.push(Recorded {
            name: case.name.to_owned(),
            extension: case.extension.to_owned(),
            text,
        });
    }
    results
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = std::env::var_os("TERN_HARNESS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| tempfile::tempdir().unwrap().keep());
    let upstream_dir = scratch.join("upstream");
    let own_dir = scratch.join("own");
    std::fs::create_dir_all(&upstream_dir).unwrap();
    std::fs::create_dir_all(&own_dir).unwrap();

    let cases = build_cases();
    let mut upstream_results = Vec::with_capacity(cases.len());
    for case in &cases {
        let path = upstream_dir.join(format!("{}{}", case.name, case.extension));
        std::fs::write(&path, &case.bytes).unwrap();
        let text = run_upstream_worker(&node, &checkout, &path, case.extension);
        upstream_results.push(Recorded {
            name: case.name.to_owned(),
            extension: case.extension.to_owned(),
            text,
        });
    }
    let own_results = run_own(&own_dir, &cases).await;

    let mut differences = Vec::new();
    for (upstream, own) in upstream_results.iter().zip(&own_results) {
        if upstream != own {
            differences.push(format!(
                "{} ({}):\n  upstream: {:?}\n  own mode: {:?}",
                upstream.name, upstream.extension, upstream.text, own.text
            ));
        }
    }
    for difference in &differences {
        eprintln!("{difference}");
    }
    if std::env::var_os("TERN_RECORD").is_some() {
        std::fs::write(
            FIXTURE,
            serde_json::to_string_pretty(&upstream_results).unwrap() + "\n",
        )
        .unwrap();
        eprintln!("recorded {FIXTURE}");
    }
    assert!(
        differences.is_empty(),
        "{} differences across {} documents",
        differences.len(),
        cases.len()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn own_mode_matches_the_recorded_upstream() {
    let recorded: Vec<Recorded> =
        serde_json::from_str(&std::fs::read_to_string(FIXTURE).expect("recorded fixture"))
            .expect("valid fixture json");
    let dir = tempfile::tempdir().unwrap();
    let cases = build_cases();
    let own_results = run_own(dir.path(), &cases).await;
    assert_eq!(recorded.len(), own_results.len());
    for (expected, actual) in recorded.iter().zip(&own_results) {
        assert_eq!(
            expected, actual,
            "mismatch for {} ({})",
            expected.name, expected.extension
        );
    }
}
