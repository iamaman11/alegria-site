use operation_protocol::signed_mcp_admission_v1::{
    seal_one_step_admission_for_private_fixture_v1, IngressDispositionV1, IngressReplyV1,
    SignedOneStepAdmissionV1,
};

#[derive(serde::Serialize)]
struct McpWireFixture<'a> {
    admission: SignedOneStepAdmissionV1,
    replies: [IngressReplyV1<'a>; 3],
}

fn main() {
    let request_id = "d54eb078-c5e9-49ba-bc6e-c3a91fa778ca";
    let admission = seal_one_step_admission_for_private_fixture_v1(
        request_id,
        "https://auth.example.org",
        "https://mcp.example.org/mcp",
        "verified-human-123",
        1_900_000_000,
        "c62d0fe6-49a4-4b15-9ced-1dc3e0c6300d",
        &[0xab; 32],
    );
    let replies = [
        IngressDispositionV1::AdmissionDenied,
        IngressDispositionV1::RequestReserved,
        IngressDispositionV1::OutcomeUnknown,
    ]
    .map(|disposition| IngressReplyV1::new(request_id, disposition));
    serde_json::to_writer(
        std::io::stdout().lock(),
        &McpWireFixture { admission, replies },
    )
    .expect("serialize MCP wire fixture");
}
