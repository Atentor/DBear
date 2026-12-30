[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Trace,
    [string]$PresentMonCsv,
    [ValidateRange(0, [double]::MaxValue)][double]$FromSeconds = 0,
    [ValidateRange(0, [double]::MaxValue)][double]$ToSeconds = [double]::MaxValue
)

$ErrorActionPreference = 'Stop'

function Get-Stats([string]$Name, [object[]]$Values) {
    $sorted = @($Values | Where-Object { $null -ne $_ } | Sort-Object)
    if ($sorted.Count -eq 0) { return }
    [pscustomobject]@{
        Medida = $Name
        Amostras = $sorted.Count
        P50_ms = [math]::Round($sorted[[math]::Ceiling(0.50 * $sorted.Count) - 1], 3)
        P95_ms = [math]::Round($sorted[[math]::Ceiling(0.95 * $sorted.Count) - 1], 3)
        Max_ms = [math]::Round($sorted[-1], 3)
        Acima50ms = @($sorted | Where-Object { $_ -gt 50 }).Count
        Acima100ms = @($sorted | Where-Object { $_ -gt 100 }).Count
    }
}

$records = @(Get-Content -LiteralPath $Trace -Encoding UTF8 | ForEach-Object { ConvertFrom-Json $_ })
$capture = $records | Where-Object event -eq 'capture' | Select-Object -First 1
if (-not $capture) { throw 'Trace invalido ou sem cabecalho.' }
$renderer = $records | Where-Object event -eq 'renderer' | Select-Object -Last 1
$end = $records | Where-Object event -eq 'end' | Select-Object -Last 1
$frames = @($records | Where-Object {
    $_.event -eq 'frame' -and $_.at_us / 1e6 -ge $FromSeconds -and $_.at_us / 1e6 -lt $ToSeconds
})
$operations = @($records | Where-Object {
    $_.event -eq 'operation' -and $_.at_us / 1e6 -ge $FromSeconds -and $_.at_us / 1e6 -lt $ToSeconds
})

[pscustomobject]@{
    Versao = $capture.version
    PID = $capture.pid
    Arquitetura = $capture.arch
    AssertivasDebug = $capture.debug_assertions
    Sessao = $capture.session
    Renderizador = $renderer.renderer
    Backend = $renderer.backend
    Adaptador = $renderer.adapter
    TipoDispositivo = $renderer.device_type
    Fornecedor = $renderer.vendor
    Driver = $renderer.driver
    VersaoDriverOuAPI = $renderer.version
    BordaNativa = $renderer.native_decoration
    JanelaPx = "$($renderer.width_px) x $($renderer.height_px)"
    Escala = $renderer.scale
    JanelaInicial_ms = $renderer.startup_us / 1000
    PrimeiroQuadro_ms = $(if ($frames.Count) { $frames[0].at_us / 1000 })
    Quadros = $frames.Count
    Passes = ($frames | Measure-Object -Property passes -Sum).Sum
    CacheAcertos = ($frames | Measure-Object -Property cache_hits -Sum).Sum
    CacheFaltas = ($frames | Measure-Object -Property cache_misses -Sum).Sum
    PicoPrivado_MiB = ($frames | Measure-Object -Property private_bytes -Maximum).Maximum / 1MB
    DropRegistros = $end.dropped_records
    EntradasAbandonadas = $end.abandoned_inputs
} | Format-List

if (-not $renderer -or -not $end) { Write-Warning 'Captura incompleta. Feche o DBear pela janela.' }

# The v2 CPU start plus busy time gives PresentStartTime in PresentMon.
# Accept a match only if exactly one event for our PID lands within the
# native pre-paint/return interval.
$present = @()
if ($PresentMonCsv) {
    if (-not $capture.qpc_hz) { throw 'Esta captura nao contem relogio QPC.' }
    $culture = [Globalization.CultureInfo]::InvariantCulture
    $csv = @(Import-Csv -LiteralPath $PresentMonCsv)
    if (!$csv.Count -or !$csv[0].PSObject.Properties['CPUStartQPC'] -or
        !$csv[0].PSObject.Properties['DisplayLatency']) {
        throw 'Use PresentMon com --qpc_time --v2_metrics e acompanhamento de display.'
    }
    $present = @($csv | Where-Object { $_.ProcessID -eq $capture.pid } | ForEach-Object {
        $cpu = 0L
        $busy = 0.0
        $display = 0.0
        if ([long]::TryParse($_.CPUStartQPC, [Globalization.NumberStyles]::Integer, $culture, [ref]$cpu) -and
            [double]::TryParse($_.MsCPUBusy, [Globalization.NumberStyles]::Float, $culture, [ref]$busy)) {
            [pscustomobject]@{
                PresentQpc = [long]($cpu + $busy * $capture.qpc_hz / 1000)
                DisplayQpc = $(if ([double]::TryParse($_.DisplayLatency, [Globalization.NumberStyles]::Float, $culture, [ref]$display) -and
                    $_.DisplayedTime -ne 'NA') {
                    [long]($cpu + $display * $capture.qpc_hz / 1000)
                })
            }
        }
    } | Sort-Object PresentQpc)
}

$presentIndex = 0
$actions = foreach ($frame in $frames) {
    $matched = $null
    if ($presentIndex -lt $present.Count -and $frame.pre_paint_qpc -and $frame.backend_return_qpc) {
        while ($presentIndex -lt $present.Count -and $present[$presentIndex].PresentQpc -lt $frame.pre_paint_qpc) {
            ++$presentIndex
        }
        $start = $presentIndex
        while ($presentIndex -lt $present.Count -and $present[$presentIndex].PresentQpc -le $frame.backend_return_qpc) {
            ++$presentIndex
        }
        if ($presentIndex -eq ($start + 1)) { $matched = $present[$start] }
    }
    foreach ($action in $frame.actions) {
        $name = if ($action.source) { "aba/$($action.source)" }
            elseif ($frame.editor_changed -and $action.kind -in @('key', 'ime_commit')) { 'digitacao' }
            else { $action.kind }
        [pscustomobject]@{
            Acao = $name
            Inicio = $action.to_begin_us / 1000
            Ativacao = $(if ($null -ne $action.to_selection_us) { $action.to_selection_us / 1000 })
            PrePaint = $action.to_pre_paint_us / 1000
            Backend = $action.to_backend_return_us / 1000
            Passes = $frame.passes
            Quadros = $action.frames
            PresentHost = $(if ($matched -and $action.input_qpc -and $matched.PresentQpc -ge $action.input_qpc) {
                ($matched.PresentQpc - $action.input_qpc) * 1000 / $capture.qpc_hz
            })
            DisplayHost = $(if ($matched.DisplayQpc -and $action.input_qpc -and $matched.DisplayQpc -ge $action.input_qpc) {
                ($matched.DisplayQpc - $action.input_qpc) * 1000 / $capture.qpc_hz
            })
        }
    }
}

$metrics = foreach ($group in ($actions | Group-Object Acao)) {
    Get-Stats "$($group.Name) ate inicio do passe" $group.Group.Inicio
    Get-Stats "$($group.Name) ate ativacao" $group.Group.Ativacao
    Get-Stats "$($group.Name) ate pre-paint" $group.Group.PrePaint
    Get-Stats "$($group.Name) ate retorno do backend" $group.Group.Backend
    Get-Stats "$($group.Name) ate presentacao no host" $group.Group.PresentHost
    Get-Stats "$($group.Name) ate exibicao no host" $group.Group.DisplayHost
}
$metrics | Format-Table -AutoSize

$actions | Group-Object Acao | ForEach-Object {
    [pscustomobject]@{
        Acao = $_.Name
        Amostras = $_.Count
        MaisDeUmPasse = @($_.Group | Where-Object Passes -gt 1).Count
        MaisDeUmQuadro = @($_.Group | Where-Object Quadros -gt 1).Count
    }
} | Format-Table -AutoSize

$stages = @(foreach ($frame in $frames) { $frame.stages }) + $operations
$stageStats = foreach ($stage in ($stages | Group-Object stage)) {
    $stats = Get-Stats $stage.Name @($stage.Group | ForEach-Object { $_.duration_us / 1000 })
    $stats | Add-Member -NotePropertyName Chamadas -NotePropertyValue (($stage.Group | Measure-Object calls -Sum).Sum)
    $stats | Add-Member -NotePropertyName Itens -NotePropertyValue (($stage.Group | Measure-Object items -Sum).Sum)
    $stats | Add-Member -NotePropertyName Bytes -NotePropertyValue (($stage.Group | Measure-Object bytes -Sum).Sum)
    $stats
}
$stageStats | Format-Table -AutoSize
