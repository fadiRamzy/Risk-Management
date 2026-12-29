/* SYNTHETIC TEST FIXTURE — بيانات اصطناعية بالكامل لأغراض الاختبار فقط.
 *
 * Every name, identifier, account detail, and amount below is invented.
 * No real customer data, no copied customer report, no real institution
 * codes (TESTBNK1/TESTBNK2 are absent from iscore/data/codes.json, so the
 * parser's institution lookup must miss and yield "غير معروف").
 *
 * Generator: minimal pure-JS PDF writer (no dependencies). Characters are
 * encoded as single-byte codes mapped to Unicode through a ToUnicode CMap
 * — exactly what pdf.js uses for text extraction.
 *
 * Arabic layout mirrors real iScore producer PDFs: glyphs are emitted in
 * VISUAL order (word-level bidi mirroring — Arabic words reversed, word
 * order reversed, Latin/digit runs intact). pdf.js applies the bidi
 * algorithm during extraction and restores logical order, which is the
 * same round-trip production Arabic reports take through the wizard.
 * Glyph shapes in a viewer are placeholders; that is intentional. The
 * fixture exercises the real pdf.js text-extraction + IscoreParser
 * pipeline in Chromium, in the same item order and page structure as a
 * two-page detailed-format ("تقرير ائتماني أفراد") iScore report.
 */

// ---------------------------------------------------------------------------
// Fictional report content (reading order per page). All values invented.
// ---------------------------------------------------------------------------

const PAGE_1_LINES = [
  "آيسكور",
  "تقرير ائتماني أفراد",
  "رقم التقرير SYN-2026-001",
  "اسم: كريم سامي عبد الحميد النجار نوع التعريف: بطاقة رقم قومي",
  "رقم التعريف: 29912319999991",
  "التقييم الرقمي: 612",
  "تاريخ الميلاد: 12 مارس 1990",
  "تاريخ الاستعلام: 5 يناير 2026",
  "النوع: ذكر",
  "الحالة الاجتماعية: متزوج",
  "الاشغال: موظف اتصال: 01000000000",
  "التسهيل ائتماني 1 | قرض شخصي | تاريخ اخر اقرار البيانات كود الجهة: TESTBNK1",
  "بيانات اصدار التسهيل: 15 يونيو 2023 جنيه مصري 250,000 غ م 5,400",
  "بيانات السداد: حالة التسهيل ساري",
  "لمعرف المقترض: ضامن شخصي",
  "بيانات التأخير: 36 0 0 12 36 غ م منتظم",
  "اخر سداد: نوفمبر 2025 5,400 2 ديسمبر 2025 غ م شهرى 231,500",
  "شيكات مرتدة مستحقة جنيه مصري 2 15,000",
  "Page 1 of 2",
];

const PAGE_2_LINES = [
  "Page 2 of 2",
  "التسهيل ائتماني 2 | بطاقة ائتمانية | تاريخ اخر اقرار البيانات كود الجهة: TESTBNK2",
  "بيانات اصدار التسهيل: 10 أبريل 2022 جنيه مصري 80,000 غ م 2,000",
  "بيانات السداد: 20 فبراير 2025 مغلق",
  "لمعرف المقترض: مقترض / حامل البطاقة الاساسية",
  "بيانات التأخير: 24 20 1,500 4 24 غ م متأخر حتى 30 يوم",
];

// ---------------------------------------------------------------------------
// Minimal PDF builder (uncompressed streams, exact xref offsets).
// ---------------------------------------------------------------------------

function codeMapFor(pagesLines) {
  const map = new Map();
  let next = 0x20;
  for (const lines of pagesLines) {
    for (const line of lines) {
      for (const ch of line) {
        if (!map.has(ch)) {
          if (next > 0xff) throw new Error("fixture alphabet exceeds single-byte codes");
          map.set(ch, next++);
        }
      }
    }
  }
  return map;
}

function encodeLine(line, map) {
  let hex = "";
  for (const ch of line) hex += map.get(ch).toString(16).padStart(2, "0");
  return hex.toUpperCase();
}

/**
 * Word-level bidi visual ordering for our controlled lines: reverse word
 * order; reverse characters inside Arabic words; keep Latin/digit words
 * intact. pdf.js reorders back to logical order on extraction.
 */
function visualOrder(line) {
  if (!/[\u0600-\u06FF]/.test(line)) return line; // pure-Latin/digit lines stay LTR
  return line
    .split(" ")
    .reverse()
    .map((w) => (/[\u0600-\u06FF]/.test(w) ? [...w].reverse().join("") : w))
    .join(" ");
}

function textContentStream(lines, map) {
  const parts = [];
  let y = 740;
  for (const line of lines) {
    parts.push(`BT /F1 11 Tf 1 0 0 1 36 ${y} Tm <${encodeLine(visualOrder(line), map)}> Tj ET`);
    y -= 24;
  }
  return Buffer.from(parts.join("\n") + "\n", "ascii");
}

function toUnicodeCMap(map) {
  const entries = [...map.entries()].map(
    ([ch, code]) =>
      `<${code.toString(16).toUpperCase().padStart(2, "0")}> <${ch
        .codePointAt(0)
        .toString(16)
        .toUpperCase()
        .padStart(4, "0")}>`
  );
  if (entries.length === 0) entries.push("<20> <0020>"); // dummy, keeps CMap valid
  const blocks = [];
  for (let i = 0; i < entries.length; i += 100) { // CMap spec: max 100 per bfchar block
    const chunk = entries.slice(i, i + 100);
    blocks.push(`${chunk.length} beginbfchar\n${chunk.join("\n")}\nendbfchar`);
  }
  return [
    "/CIDInit /ProcSet findresource begin",
    "12 dict begin",
    "begincmap",
    "/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def",
    "/CMapName /Adobe-Identity-UCS def",
    "/CMapType 2 def",
    "1 begincodespacerange",
    "<00> <FF>",
    "endcodespacerange",
    ...blocks,
    "endcmap",
    "CMapName currentdict /CMap defineresource pop",
    "end",
    "end",
    "",
  ].join("\n");
}

function streamObject(dictExtra, data) {
  return Buffer.concat([
    Buffer.from(`<< /Length ${data.length} ${dictExtra} >>\nstream\n`, "ascii"),
    data,
    Buffer.from("\nendstream", "ascii"),
  ]);
}

/** Assemble a PDF from page content streams (Buffers). Font/CMap included. */
function buildPdf(contents, textMap) {
  const n = contents.length;
  const pageNum = (i) => 3 + i;
  const contNum = (i) => 3 + n + i;
  const fontNum = 3 + 2 * n;
  const cmapNum = fontNum + 1;
  const infoNum = cmapNum + 1;

  const bodies = new Map();
  bodies.set(1, Buffer.from("<< /Type /Catalog /Pages 2 0 R >>", "ascii"));
  bodies.set(
    2,
    Buffer.from(
      `<< /Type /Pages /Kids [${contents.map((_, i) => `${pageNum(i)} 0 R`).join(" ")}] /Count ${n} >>`,
      "ascii"
    )
  );
  contents.forEach((data, i) => {
    bodies.set(
      pageNum(i),
      Buffer.from(
        `<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents ${contNum(i)} 0 R ` +
          `/Resources << /Font << /F1 ${fontNum} 0 R >> >> >>`,
        "ascii"
      )
    );
    bodies.set(contNum(i), streamObject("", data));
  });
  bodies.set(
    fontNum,
    Buffer.from(
      `<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding /ToUnicode ${cmapNum} 0 R >>`,
      "ascii"
    )
  );
  bodies.set(cmapNum, streamObject("", Buffer.from(toUnicodeCMap(textMap), "ascii")));
  bodies.set(
    infoNum,
    Buffer.from(
      "<< /Title (SYNTHETIC iScore fixture - fictional test data only) " +
        "/Author (Risk-Management E2E) /Creator (tests-e2e/iscore-fixture.mjs) >>",
      "ascii"
    )
  );

  const chunks = [Buffer.from("%PDF-1.4\n", "ascii"), Buffer.from([0x25, 0xe2, 0xe3, 0xcf, 0xd3, 0x0a])];
  let offset = chunks.reduce((a, b) => a + b.length, 0);
  const offsets = new Map();
  for (let num = 1; num <= infoNum; num++) {
    const head = Buffer.from(`${num} 0 obj\n`, "ascii");
    const tail = Buffer.from("\nendobj\n", "ascii");
    offsets.set(num, offset);
    chunks.push(head, bodies.get(num), tail);
    offset += head.length + bodies.get(num).length + tail.length;
  }
  const xrefStart = offset;
  let xref = `xref\n0 ${infoNum + 1}\n0000000000 65535 f \n`;
  for (let num = 1; num <= infoNum; num++) {
    xref += `${String(offsets.get(num)).padStart(10, "0")} 00000 n \n`;
  }
  xref += `trailer\n<< /Size ${infoNum + 1} /Root 1 0 R /Info ${infoNum} 0 R >>\nstartxref\n${xrefStart}\n%%EOF\n`;
  chunks.push(Buffer.from(xref, "ascii"));
  return Buffer.concat(chunks);
}

/** Two-page detailed-format synthetic iScore-like report (fictional data). */
export function buildIscorePdf() {
  const pages = [PAGE_1_LINES, PAGE_2_LINES];
  const map = codeMapFor(pages);
  return buildPdf(pages.map((lines) => textContentStream(lines, map)), map);
}

/** Single-page PDF with only an inline image and no text layer (scanned-like). */
export function buildImageOnlyPdf() {
  const content = Buffer.concat([
    Buffer.from("q 200 0 0 200 100 300 cm BI /W 2 /H 2 /CS /G /BPC 8 ID\n", "ascii"),
    Buffer.from([0x7f, 0x40, 0x40, 0x7f]),
    Buffer.from("\nEI Q\n", "ascii"),
  ]);
  return buildPdf([content], new Map());
}
