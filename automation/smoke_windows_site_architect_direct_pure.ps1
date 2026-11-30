#requires -Version 7.0
# Offline native PowerShell regression. Never touches Docker or starts Temporal.
$ErrorActionPreference = 'Stop'
$script = Join-Path $PSScriptRoot '../infra/local/windows_site_architect_direct_pure.ps1'
$valid = '{"operation":{"id":"semantic.entity_spans","revision":1},"input":{"section_id":"s1","raw_text":"one EUR"}}'
$result = & $script -Action Validate -CommandJson $valid
if ($result -cne 'PURE_COMMAND=STRUCTURALLY_VALID_NOT_STARTED OWNER_DTO=NOT_VALIDATED') {
    throw "offline pure command did not validate: $result"
}
foreach ($invalid in @(
    '{}',
    '{"operation":{"id":"semantic.entity_spans","revision":1},"input":[],"tenant":"attacker"}',
    '{"operation":{"id":"semantic.entity_spans","revision":1},"input":null}',
    '{"operation":{"id":"semantic.entity_spans","revision":1},"input":{},"grant":"not-allowed"}',
    '{"operation":{"id":"semantic.entity_spans","revision":1,"route":"attacker"},"input":{}}',
    '{"operation":{"id":"semantic.entity_spans","revision":0},"input":{}}',
    '{"operation":{"id":"semantic.entity_spans","revision":1},"input":{}} trailing'
)) {
    $rejected = $false
    try { & $script -Action Validate -CommandJson $invalid | Out-Null }
    catch { $rejected = $true }
    if (-not $rejected) { throw 'invalid pure operation command was accepted' }
}
Write-Output 'WINDOWS_DIRECT_PURE_OFFLINE: OK (no Docker/SQL/Temporal Start)'
