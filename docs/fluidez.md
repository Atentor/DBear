# Medição de fluidez do DBear

No Windows x64, o DBear desenha a interface na CPU e usa o GDI para exibir os quadros. Esse é o único modo de renderização, tanto no console local quanto em TS/RDP. Confira a sessão e a indicação **GDI · CPU (software)** em **Ajuda → Renderização**.

Use uma compilação release e faça uma captura por cenário e por rodada. Execute os comandos na raiz do projeto. Quando a janela abrir, faça as ações em primeiro plano e feche o DBear normalmente. O PowerShell aguarda o encerramento antes de gerar o resumo.

```powershell
cargo build --locked --release -p dbear
$trace = Join-Path $PWD "target\fluidez-$(Get-Date -Format 'yyyyMMdd-HHmmss-fff').jsonl"
$env:DBEAR_UI_TRACE = $trace
try {
    Start-Process -FilePath .\target\release\DBear.exe -Wait
} finally {
    Remove-Item Env:DBEAR_UI_TRACE
}
& .\scripts\measure-ui-trace.ps1 -Trace $trace
```

O diagnóstico só grava quando `DBEAR_UI_TRACE` aponta para um arquivo novo. O arquivo JSON Lines registra tempos, contagens, sessão, tamanho da janela, escala e amostras de memória privada. Os campos `renderer=software`, `backend=GDI` e `device_type=Cpu` identificam o desenho pela CPU. Os campos de fornecedor e versão do driver gráfico ficam vazios.

O resumo distingue o tempo até o início do passe, aplicação da seleção, saída da interface e retorno do backend. A troca antecipada na barra registra `pointer_press`. Cliques completos no mesmo lote e seleções no menu registram `pointer_release`. Os passes internos descartados pelo egui contam na duração da ação. A troca de aba só completa a amostra quando o quadro levado ao renderizador contém a nova seleção e o conteúdo correspondente. O grupo de digitação inclui quadros em que o editor modificou a revisão do texto. Os campos de duração do quadro são tempos decorridos, que incluem espera da thread por CPU.

O perfil mede preparação do editor, aplicação de catálogo e de páginas da grade, recuperação, abertura e gravação de scripts, fila e consulta de DDL e restauração do workspace. Operações assíncronas aparecem em registros próprios. Os bytes e itens são contagens de trabalho dos trechos instrumentados. A coluna de memória apresenta o maior valor das amostras de memória privada feitas durante os quadros. Confira se a captura terminou e se a fila de gravação registrou perdas no resumo.

## Apresentação no host e transporte remoto

Em GDI, o tempo do backend inclui a preparação das malhas, a atualização da imagem e a cópia das linhas alteradas para a janela. Um quadro sem mudanças pode terminar sem efetuar a cópia. Esse tempo não mede a chegada ao monitor do cliente remoto.

O Windows controla a composição da área de trabalho e a transmissão pelo RDP. Para medir o atraso percebido no cliente, filme o gesto e a tela juntos em alta frequência. No host, colete a [espera de entrada por processo](https://learn.microsoft.com/en-us/windows-server/remote/remote-desktop-services/rds-rdsh-performance-counters/) e os [contadores de quadros, perdas e codificação do RDP](https://learn.microsoft.com/en-us/azure/virtual-desktop/remotefx-graphics-performance-counters).

## Rodadas de comparação

1. Use os mesmos scripts de 10, 1.000, 2.048, 10.000, 50.000 linhas e uma linha acima de 128 KiB. Reserve séries para poucas abas e para 50 a 200 abas, mantendo tamanho da janela e DPI.
2. Faça três rodadas de 30 ações ou mais. Separe clique na barra, clique no menu, `Ctrl+Tab`, digitação, arraste e `Ctrl+A`. Meça abertura a frio, retorno com cache e retorno após carga suficiente para expulsar uma aba do cache. Use `-FromSeconds` e `-ToSeconds` para extrair intervalos de uma captura.
3. Repita com atualização do catálogo, páginas ordenadas ou filtradas na grade, rascunhos modificados, abertura de arquivo e geração de DDL. Use a mesma massa no disco local e na unidade redirecionada. Em um workspace grande, compare a primeira janela e o primeiro quadro do editor.
4. Repita no console e no TS com um monitor, depois na configuração habitual. Anote resolução, sessões ativas e tempo de ida e volta da rede (RTT). Compare as sessões sob a mesma carga. Registre os percentis, os máximos e a contagem de amostras acima de 50 e 100 ms no [roteiro de homologação](homologacao.md).

## Histórico de alternância de abas em WGPU e OpenGL

Os resultados abaixo são de versões anteriores à adoção exclusiva do GDI. Para os ensaios com desenho pela CPU, consulte [Resposta das abas em GDI](desempenho.md#resposta-das-abas-em-gdi).

O ensaio usou release x64 em console, Windows 11 build 26300, Ryzen 7 8700F e GeForce RTX 3060 com driver 621.24. A janela tinha 1280 × 790 px, escala de 100% e bordas nativas. O ensaio alternou dois scripts sintéticos sem banco conectado. Cada cenário teve três rodadas de 30 cliques por versão, com a revisão `cecbb42` como linha de base. O processo de bancada enviou as mensagens de ponteiro ao loop Win32 da janela. Os tempos começam na chegada da liberação do botão ao winit e incluem a primeira troca para uma aba fria.

Cada célula de tempo apresenta a linha de base seguida da versão com as otimizações.

| Renderizador | Linhas por aba | p50 até quadro consistente | p95 até quadro consistente | Máximo até quadro consistente | p95 até retorno do backend | Pico de memória privada amostrada |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| WGPU/Vulkan | 10 | 1,463 → 0,310 ms | 1,665 → 0,407 ms | 1,783 → 0,501 ms | 3,748 → 1,327 ms | 376,5 → 376,0 MiB |
| WGPU/Vulkan | 10.000 | 4,758 → 0,446 ms | 5,232 → 0,626 ms | 7,263 → 1,473 ms | 7,527 → 1,761 ms | 383,9 → 385,1 MiB |
| Glow/OpenGL | 10 | 1,307 → 0,338 ms | 1,586 → 0,430 ms | 1,726 → 0,492 ms | 3,725 → 1,216 ms | 84,8 → 83,7 MiB |
| Glow/OpenGL | 10.000 | 4,713 → 0,569 ms | 5,183 → 0,704 ms | 5,870 → 1,512 ms | 7,165 → 1,551 ms | 145,0 → 144,7 MiB |

Na versão inicial, as 360 trocas chegaram a um quadro consistente após um redesenho. Na versão otimizada daquele ensaio, as 360 trocas ficaram consistentes no primeiro quadro enviado ao renderizador. Nas duas versões, houve zero amostras acima de 50 ou 100 ms e zero perdas na gravação do diagnóstico.

Uma série adicional com 100 abas no WGPU alternou duas abas de 10.000 linhas entre 98 abas de 100 linhas. As 90 trocas ficaram consistentes no primeiro quadro. O p50 foi de 0,457 ms, o p95 de 0,552 ms e o máximo de 1,534 ms. O p95 até o retorno do backend foi de 1,609 ms.

## Histórico de medições locais por subsistema

Ensaios release x64 em Windows 11 com Ryzen 7 8700F. O teste do editor inclui interface e tesselação em CPU. A apresentação na tela e a transmissão via TS exigem a coleta descrita acima.

| Script | Primeiro quadro | p95 ao retornar com o layout retido | p95 ao retornar após descarte |
| --- | ---: | ---: | ---: |
| 10 linhas | 1,86 ms | 0,05 ms | 0,15 ms |
| 1.000 linhas | 1,75 ms | 0,19 ms | 0,80 ms |
| 2.048 linhas | 2,85 ms | 0,29 ms | 1,82 ms |
| 10.000 linhas | 2,87 ms | 0,17 ms | 2,09 ms |
| 50.000 linhas | 9,33 ms | 0,20 ms | 8,31 ms |
| Linha única acima de 128 KiB | 17,05 ms | 5,19 ms | 17,05 ms |

O teste controla a retenção do layout diretamente, com 90 ações por tipo de retorno. No DBear, a memória de preparação das abas inativas tem limite estimado de 24 MiB por janela, com descarte das menos recentes. O script de 50.000 linhas ocupou cerca de 7,2 MiB de preparação. A linha única ocupou cerca de 44 MiB e ultrapassou o limite. O p95 de **Ctrl+A** no script de 50.000 linhas caiu de 81,13 ms na série original para 2,98 ms na série final.

Na grade ordenada com 100.000 linhas, receber páginas de 1.000 linhas ocupava a interface por 5,94 ms no p95 de uma rodada. Com a ordenação em fatias, a maior fatia registrada em uma nova rodada foi de 2,33 ms. O tempo total até publicar a nova ordem inclui todas as fatias.

Na atualização de 50.000 objetos com tamanhos conhecidos e ordem estável, o p95 da mesclagem caiu de 38,29 para 3,76 ms. Uma reordenação total dos objetos exigiu 12,93 ms no p95. A primeira construção do índice de tamanhos passou de 4,38 para 2,63 ms no p95 em duas rodadas do candidato, após ajustar a alocação do índice.

Em 30 amostras por versão, o p95 do despacho de salvamento na interface caiu de 0,42 para 0,08 ms para um arquivo local de 1,95 MB. O p95 da abertura após a escolha do arquivo caiu de 22,00 para 18,21 ms. O p95 da escrita completa variou de 12,60 para 15,18 ms.

No workspace sintético de 50 abas e 15,5 MB de SQL, o p95 da restauração do modelo caiu de 4,00 para 0,13 ms. A abertura e a decodificação do workspace dominaram o tempo dessa etapa, com p95 de 127,10 e 140,43 ms nas duas versões. Essa leitura precede a criação da janela para recuperar o tamanho e o estado de maximização.

```powershell
cargo test --locked --release -p sql-editor --test performance -- --ignored --nocapture --test-threads=1 --skip wheel_scroll
cargo test --locked --release -p data-grid grid_workload -- --ignored --nocapture --test-threads=1
cargo test --locked --release -p database --test catalog_fluency -- --ignored --nocapture
```
