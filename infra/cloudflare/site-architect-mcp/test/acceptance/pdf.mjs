// Fixed ASCII PDF with a real cross-reference table. Page two in the
// partial variant contains only a rectangle and has no extractable text.
export function pdfSnapshot(partial) {
  const page = (stream) => `<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents ${stream} 0 R >>`;
  const stream = (text) => `<< /Length ${text.length} >>\nstream\n${text}\nendstream`;
  const objects = [
    "<< /Type /Catalog /Pages 2 0 R >>",
    partial ? "<< /Type /Pages /Kids [3 0 R 6 0 R] /Count 2 >>" : "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    page(5),
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    stream("BT /F1 12 Tf 72 700 Td (Delivery within three days.) Tj ET"),
  ];
  if (partial) objects.push(page(7), stream("72 700 100 20 re f"));
  let pdf = "%PDF-1.4\n";
  const offsets = ["0000000000 65535 f "];
  for (const [index, object] of objects.entries()) {
    offsets.push(String(pdf.length).padStart(10, "0") + " 00000 n ");
    pdf += `${index + 1} 0 obj\n${object}\nendobj\n`;
  }
  const start = pdf.length;
  pdf += `xref\n0 ${offsets.length}\n${offsets.join("\n")}\ntrailer\n<< /Size ${offsets.length} /Root 1 0 R >>\nstartxref\n${start}\n%%EOF\n`;
  return { pdf_bytes: [...Buffer.from(pdf)], content_hash: partial ? "5b9f15892d1963f0bddee06a34df13707cb9ebcca9fcab6d0814f75013f28817" : "8f0ec4ec8457fdfc72021afea4334e4e0457082dd1f158a7f7db949134f32e24" };
}
