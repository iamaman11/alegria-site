#requires -Version 7.0
# Offline native PowerShell regression. Never touches Docker or starts Temporal.
$ErrorActionPreference = 'Stop'
$script = Join-Path $PSScriptRoot '../infra/local/windows_site_architect_direct_pure.ps1'
$valid = '{"operation":{"id":"semantic.entity_spans","revision":1},"input":{"section_id":"s1","raw_text":"one EUR"}}'
$result = & $script -Action Validate -CommandJson $valid
if ($result -cne 'PURE_COMMAND=STRUCTURALLY_VALID_NOT_STARTED OWNER_DTO=NOT_VALIDATED') {
    throw "offline pure command did not validate: $result"
}
$recipe = '{"steps":[{"id":"extract","operation":{"id":"semantic.entity_spans","revision":1},"inputs":{"input":{"kind":"literal","value":{"section_id":"s1","raw_text":"one EUR"}}}},{"id":"canonical","operation":{"id":"semantic.canonicalize_mentions","revision":1},"inputs":{"input":{"kind":"produced","step":"extract","port":"output"}}}]}'
$recipeStatus = & $script -Action ValidateRecipe -CommandJson $recipe
if ($recipeStatus -cne 'PURE_RECIPE=STRUCTURALLY_VALID_NOT_STARTED OWNER_DTO=NOT_VALIDATED') {
    throw "offline pure recipe did not validate: $recipeStatus"
}
# Dot-source the offline validation path to expose the pure environment
# constructor without loading Docker or starting any Workflow.
. $script -Action Validate -CommandJson $valid | Out-Null
$sha = '79aaec65624fb5f10d00062074d6d8836473181d'
foreach ($testCase in @(
    @{ Role = 'orchestrator'; Count = 6 },
    @{ Role = 'semantic'; Count = 4 },
    @{ Role = 'acquisition'; Count = 3 }
)) {
    $pairs = @(Get-ExpectedPureOwnerEnvironment $testCase.Role $sha)
    if ($pairs.Count -ne $testCase.Count -or
        $pairs -cnotcontains "WORKER_BUILD_ID=$sha" -or
        $pairs -cnotcontains 'TEMPORAL_URL=http://temporal-server:7233' -or
        $pairs -cnotcontains 'TEMPORAL_NAMESPACE=site-architect-pilot') {
        throw "pure owner $($testCase.Role) environment strings were not independent"
    }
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
foreach ($invalid in @(
    '{}',
    '{"steps":[]}',
    '{"steps":[{"id":"x","operation":{"id":"semantic.entity_spans","revision":1},"inputs":{},"tenant":"attacker"}]}',
    '{"steps":[{"id":"x","operation":{"id":"semantic.entity_spans","revision":1},"inputs":{"input":{"kind":"produced","step":true,"port":"output"}}}]}',
    '{"steps":[{"id":"x","operation":{"id":"semantic.entity_spans","revision":1},"inputs":{"input":{"kind":"literal","value":[]}}}]}',
    '{"steps":[{"id":"x","operation":{"id":"semantic.entity_spans","revision":1},"inputs":{}}]} trailing'
)) {
    $rejected = $false
    try { & $script -Action ValidateRecipe -CommandJson $invalid | Out-Null }
    catch { $rejected = $true }
    if (-not $rejected) { throw 'invalid pure recipe command was accepted' }
}
$rejected = $false
try { & $script -Action GetRun -RequestId '00000000-0000-0000-0000-000000000000' | Out-Null }
catch { $rejected = $true }
if (-not $rejected) { throw 'invalid Temporal correlation ID was accepted' }
Write-Output 'WINDOWS_DIRECT_PURE_OFFLINE: OK (one/recipe/readback, no Docker/SQL/Temporal Start)'
