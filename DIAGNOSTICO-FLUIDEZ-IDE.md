# Diagnóstico de fluidez do DBear no Windows e via TS

Levantamento de 29/12/2026 sobre o commit `26a1009`. O foco é o tempo entre selecionar um script já aberto e poder editá-lo. Abrir um arquivo ou DDL e selecionar texto dentro de um script também entram no roteiro, pois percorrem caminhos diferentes. Este documento prepara a implementação das melhorias.

## O que tratar primeiro

1. Medir o clique até o primeiro quadro consistente. Marcar a chegada do evento à IDE, a ativação da aba, o preparo do editor, a apresentação no host e a mudança visível no cliente TS. Essa separação determina se o tempo está no DBear, na composição do Windows ou no caminho remoto.
2. Priorizar o retorno a scripts grandes. O DBear descarta imediatamente a preparação visual das abas grandes que perdem o foco. Voltar a uma delas refaz trabalho de todo o documento na thread da interface.
3. Reproduzir a troca entre dois scripts curtos. Esse caso isola custos fixos, como trabalho pendente antes do clique, quadro extra e apresentação. No TS, conferir o adaptador efetivo antes de escolher qualquer configuração gráfica.

## Máquina analisada

| Item | Coleta local |
| --- | --- |
| Sistema e sessão | Windows 10 Home x64, build 19045, sessão `Console`. O cliente `mstsc` estava em execução. |
| CPU | Intel Core i3-2100 a 3,10 GHz, 2 núcleos e 4 processadores lógicos. Plano de energia **Alto desempenho** já ativo. |
| Memória | 9,91 GiB visíveis ao Windows. A coleta de oito amostras reportou 4,56–4,75 GiB disponíveis. |
| Armazenamento | SSD SATA SanDisk de 240 GB, estado `Healthy`, volume C: com cerca de 106 GiB livres. Fila instantânea de disco zero nas oito amostras. |
| Vídeo | Intel HD Graphics, driver `9.17.10.4459`, resolução reportada de 1920 × 1080 a 74 Hz. |

A coleta de CPU e disco foi feita entre 17h38m28s e 17h38m55s, com a própria investigação em andamento. Houve seis leituras de CPU total entre 89% e 100%, com processos do VS Code e da coleta entre os maiores consumidores. Isso mostra que esse PC pode ficar sem folga de CPU sob carga concorrente. O DBear não estava em execução nessa coleta. A folga de RAM e a fila de disco observadas dão prioridade menor a investigar troca de SSD, ampliação de RAM ou plano de energia como primeira intervenção para esse sintoma.

Os contadores locais de `RemoteFX Graphics` e `RemoteFX Network` existiam e tinham zero instâncias. A edição Home pode atuar como cliente RDP. O host TS em que o DBear apresenta a piora, sua carga por sessão, o adaptador usado pelo DBear nele e a latência de entrada até a tela do cliente precisam de uma coleta própria. [Microsoft Learn — configurações do Remote Desktop](https://learn.microsoft.com/en-us/windows-server/remote/remote-desktop-services/clients/remote-desktop-allow-access)

Nesta máquina, comparar a IDE com compilações e indexação pausadas e depois sob a carga normal de trabalho. No TS, repetir com pouca ocupação e no horário em que o atraso é percebido. Se o tempo que a thread do DBear passa pronta para executar crescer enquanto o seu próprio tempo de processamento ficar estável, há evidência de contenção da máquina. Se os quadros do host saírem no prazo e o cliente mostrar o atraso, comparar primeiro resolução, número de monitores e os contadores do caminho remoto.

## Medições locais em release

**Primeiro quadro do editor SQL.** O teste isolado mediu CPU durante o processamento da interface e a tesselação, sem janela nativa. A tabela mostra a mediana de cinco rodadas. Por rodada, há um primeiro quadro e 30 quadros com o layout já calculado. Os dois testes passaram nas cinco rodadas. [Teste do editor](crates/sql-editor/tests/performance.rs#L91)

| Linhas SQL | Primeiro quadro, mediana | Primeiro quadro, mínimo–máximo | Quadro em cache, mediana dos p95 |
| ---: | ---: | ---: | ---: |
| 10 | 4,18 ms | 3,73–4,21 ms | 0,070 ms |
| 1.000 | 9,97 ms | 9,30–16,46 ms | 0,133 ms |
| 10.000 | 32,75 ms | 23,45–35,35 ms | 0,209 ms |

Com 10 mil linhas, o primeiro quadro excedeu 16,7 ms nas cinco rodadas. Isso dá peso à investigação do retorno a uma aba cujo layout foi descartado. O cenário de teste mede a primeira exibição de um editor isolado. A duração ao retornar a uma aba real ainda precisa ser medida.

**Janela sintética e renderizadores.** O exemplo nativo alternou programaticamente 200 scripts de uma linha em uma janela de 1280 × 790 pontos lógicos, sem banco, com uma fase de alternância de aproximadamente quatro segundos. Foram duas rodadas por renderizador, na ordem WGPU, Glow, Glow, WGPU, após as compilações. A escala efetiva, o adaptador e a visibilidade do quadro na tela ficaram sem medição. [Exemplo nativo](crates/app/examples/performance.rs#L44)

| Renderizador pedido | Passes da interface na fase de alternância | p95 interno de quadro nessa fase | Tempo até o primeiro passe |
| --- | ---: | ---: | ---: |
| WGPU | 36–37 | 2,88–3,62 ms | 255–273 ms |
| Glow/OpenGL | 184–198 | 2,75–2,99 ms | 101–104 ms |

O Glow executou cerca de cinco vezes mais passes nessa janela sintética, com tempo interno por quadro próximo ao do WGPU. Os passes contam chamadas à interface e indicam diferença de cadência no exemplo. Para escolher um renderizador, repetir com a janela de produção em primeiro plano, com clique real e medição de apresentação em console e no TS. O exemplo abre via `eframe::run_native` e usa opções próprias de janela. Uma sondagem WGPU feita enquanto havia compilação paralela registrou 23 passes na mesma fase, ilustrando a sensibilidade do ensaio à carga.

Comandos para repetir os cenários a partir da raiz. Os argumentos finais do exemplo selecionam o renderizador e o número de rodadas.

```powershell
cargo test --locked --release -p sql-editor --test performance -- --ignored --nocapture --test-threads=1 --skip wheel_scroll
cargo build --locked --release -p dbear --example performance
& .\target\release\examples\performance.exe wgpu 1
& .\target\release\examples\performance.exe glow 1
```

## Achados no código e propostas

### P1 · Retorno a uma aba grande

Ao trocar de aba, `focus_tab` atualiza o indicador de alteração da aba anterior e chama `release_inactive_view`. Essa chamada descarta a preparação visual do editor com pelo menos 128 KiB ou 2.048 linhas, mesmo em uma alternância repetida entre duas abas. Com busca delimitada ou diagnósticos ativos, parte do estado do documento é preservada. A nova exibição pode reconstruir o índice de linhas, clonar o texto para o layout, levantar métricas e montar uma estrutura que inclui linhas fora da área visível. Blocos de coloração maiores que 64 KiB já podem ser processados em segundo plano. [Ativação da aba](crates/app/src/model.rs#L801) · [Liberação e preparação do editor](crates/sql-editor/src/lib.rs#L171) · [Índice e sincronização do layout](crates/sql-editor/src/layout.rs#L126) · [Métricas das linhas](crates/sql-editor/src/layout.rs#L378) · [Coloração assíncrona](crates/sql-editor/src/layout.rs#L619)

- Reter a preparação das abas grandes usadas recentemente sob um orçamento global de memória. Dimensionar o orçamento com medidas de memória privada e eliminar primeiro as entradas menos recentes. Invalidar por revisão do documento, dialeto, fonte, zoom, largura ou escala conforme a dependência de cada parte do cache.
- Para uma aba fria, separar os cálculos independentes de `egui` em um trabalho cancelável por revisão. Usar os dados da região visível para mostrar texto e posição de rolagem cedo. Descartar respostas de revisões antigas e manter seleção, marca de alteração, foco, destaque sintático e histórico corretos.
- Medir separadamente a comparação do texto com o original ao sair da aba. Se aparecer na cauda, atualizar o estado a partir das revisões do editor e validar edição, undo até o original, salvar, salvar como e restauração de rascunho. [Indicador de alteração](crates/app/src/model.rs#L432)

### P1 · Clique em aba curta e consistência do primeiro quadro

A barra desenha as abas com a seleção corrente e aplica a ativação depois de processar o clique. O conteúdo do editor é desenhado mais adiante no mesmo passe. O destaque da aba e controles contextuais podem depender de outro passe. Uma troca com mudança de cor do perfil solicita explicitamente mais um redesenho. A barra e o menu de abas já limitam o desenho aos itens visíveis quando há excesso de abas. O filtro de 100 ms é do movimento passivo no Explorador. O clique recebe a última posição do ponteiro imediatamente. [Barra e menu de abas](crates/app/src/workspace.rs#L153) · [Ordem de desenho e mudança de cor](crates/app/src/desktop.rs#L423) · [Entrega da posição antes da ação](crates/app/src/native.rs#L107)

- Medir desde a liberação do botão, quando o clique é efetivado, até o quadro em que aba ativa e editor correspondem. Comparar clique na barra, menu de abas e `Ctrl+Tab`, com abas do mesmo perfil e de perfis com cores diferentes.
- Se a medida mostrar custo de um quadro extra, resolver a seleção antes de pintar as partes dependentes ou evitar o redesenho redundante. Preservar o alvo do clique, fechar com botão do meio, rolagem da barra, atalhos, foco do editor e conexão automática quando aplicável.

### P1 · Orçamento da thread da interface

O início do passe chama `poll` e a recuperação antes dos atalhos e do desenho. Há limite de oito eventos por conexão, e o trabalho global cresce com conexões e subsistemas. A chegada de metadados pode mesclar o catálogo, atualizar índices e invalidar várias abas na UI, embora as consultas de catálogo já ocorram em segundo plano. A recuperação tem verificação periódica de cinco segundos, pausa de digitação de 80 ms e adiamento de até 250 ms. A captura ainda pode comparar e copiar texto na UI. A serialização e a gravação já usam um worker. [Ordem do passe](crates/app/src/desktop.rs#L95) · [Fila de eventos](crates/app/src/model.rs#L1639) · [Aplicação do catálogo](crates/app/src/catalog_reader.rs#L269) · [Captura de rascunhos](crates/app/src/recovery.rs#L160) · [Agendamento da recuperação](crates/app/src/recovery.rs#L478)

- Medir tempo de `poll`, aplicação de catálogo, recuperação e editor no mesmo passe. Repetir com e sem consultas, catálogo e rascunhos modificados. Registrar quantos itens e bytes cada passe processou.
- Onde houver picos, limitar trabalho por tempo e reprogramar a sobra, preservando ordem por sessão, erros e eventos finais. Preparar catálogos e índices fora da UI quando a medida justificar. Para a recuperação, rastrear abas alteradas por revisão e compartilhar snapshots imutáveis, preservando o prazo de recuperação e o salvamento final ao fechar.

### P1 · Renderizador, composição e transporte via TS

O executável de produção parte de WGPU com sincronização vertical e fila desejada de um quadro. Se WGPU falhar ou identificar um adaptador de CPU, tenta Glow/OpenGL. O fallback aceita um contexto Glow que inicialize com sucesso, inclusive se a aceleração dele ainda for desconhecida. Os efeitos mais comuns já estão reduzidos. O tema desativa animação, interpolação de rolagem, piscar do cursor e sombras. [Configuração inicial](crates/app/src/main.rs#L31) · [Fallback de renderização](crates/app/src/native.rs#L27) · [Efeitos do tema](crates/theme/src/lib.rs#L262)

- Registrar em diagnóstico opcional a sessão console/RDP, backend, adaptador efetivo, tipo de dispositivo, driver e escala. Para Glow, guardar fornecedor e renderizador. Registrar também a apresentação no host. Isso diferencia software na IDE de codificação por software na sessão remota.
- Comparar WGPU e Glow com a mesma janela e carga local e no TS. Uma segunda rodada com resolução remota menor ajuda a verificar sensibilidade à área transmitida. Usar o resultado para decidir se é necessário um ajuste específico para o host ou para a sessão. Quando o host apresentar rápido e o cliente demorar, investigar rede, codificação, decodificação e carga por sessão antes de mudar o renderizador do DBear.

### P2 · Seleção de texto, abertura de arquivo e outros picos

| Cenário | O que medir e melhorar se o custo for relevante |
| --- | --- |
| Arrastar para selecionar texto ou usar `Ctrl+A` | A seleção usa o editor de texto completo. Medir arraste curto e seleção atravessando milhares de linhas. Se o destaque pesar, limitar desenho da seleção à região visível, mantendo a seleção lógica, cópia, IME, Unicode, execução do trecho e acessibilidade. [Caminho de seleção](crates/sql-editor/src/layout/passive.rs#L88) · [Editor completo](crates/sql-editor/src/lib.rs#L253) |
| Abrir `.sql` do disco ou de unidade redirecionada | O seletor de arquivos é modal. A leitura após a escolha já roda em um worker. Medir o seletor, a leitura e o primeiro layout separadamente, com o mesmo arquivo em SSD local e na unidade usada no TS. Testar gravação/abertura com arquivos grandes sem bloquear a resposta da aba atual. [Abertura de arquivo](crates/app/src/script_file.rs#L50) |
| Abrir script/DDL de um objeto | Medir espera pela sessão ocupada, consulta e primeiro quadro da aba. Se a espera dominar, dar retorno de carregamento imediato e apresentar o texto ao chegar, preservando o foco que o usuário mudou nesse intervalo. [Envio e retorno do DDL](crates/app/src/designer/definition.rs#L274) |
| Trocar de aba com grade ou catálogo ativos | Repetir com grade ordenada/filtrada recebendo páginas e catálogo grande em atualização. Se a aplicação de páginas pesar, preparar a mesclagem fora do caminho crítico ou escalonar por orçamento de tempo. [Mesclagem do índice da grade](crates/data-grid/src/order.rs#L395) |
| Abrir a IDE com sessão anterior grande | Medir abertura até primeira janela utilizável. A leitura do workspace e a restauração ocorrem antes do primeiro quadro. Avaliar restaurar primeiro o layout e a aba ativa e carregar as demais em etapas, com a recuperação preservada. [Inicialização](crates/app/src/main.rs#L27) · [Leitura e consolidação do workspace](crates/app/src/instances.rs#L24) |

## Roteiro de validação antes e depois

1. Registrar versão release x64, backend e dispositivo efetivos, tamanho da janela e DPI. Usar scripts sintéticos de 10, 1.000, 2.048, 10.000 e 50.000 linhas, além de um caso de linha única acima de 128 KiB. Testar com poucas abas e com 50–200 abas. Usar o mesmo conjunto em console, em conexão TS com um monitor e na configuração real do usuário. Se houver acesso ao console do host TS, repetir nele para separar o efeito do transporte da diferença de hardware. No TS, registrar o número de sessões ativas, resolução, RTT e variação do RTT quando disponíveis. Manter largura de janela, escala e massa constantes na comparação de backends.
2. Repetir clique real na barra, clique no menu de abas, `Ctrl+Tab`, digitação e arraste de seleção. Separar primeira abertura, retorno após outra aba e retorno após pressão no cache. Repetir com catálogo, recuperação e grade em atividade. Fazer três rodadas de pelo menos 30 ações por cenário; anotar p50, p95, máximo e quantidade acima de 50 e 100 ms.
3. Instrumentar evento recebido pelo `winit`, aplicação da seleção, preparo/layout do editor, fim do passe e apresentação no host. Coletar duração por segmento e quadro, contagem de passes, acertos do cache e memória privada. Usar um diagnóstico local e opcional com tempos e contagens, sem registrar conteúdo SQL, caminhos ou dados de conexão. Os exemplos sintéticos existentes ajudam a comparar CPU, mas a troca programática de 200 scripts de uma linha não percorre o clique nativo ou mede a tela. [Exemplo de desempenho](crates/app/examples/performance.rs#L44) · [Coleta do exemplo](scripts/measure-ui.ps1) · [Medições históricas](docs/desempenho.md)
4. No host TS, cruzar a medição interna com `User Input Delay per Process` e, quando disponíveis, contadores de quadros de entrada/saída, perdas por recursos de servidor/rede/cliente e tempo médio de codificação. Usar WPR/WPA para enxergar CPU, espera de thread, GPU e composição quando necessário. `User Input Delay` mede espera na fila antes de o processo consumir a entrada. Para clique até mudança visível no cliente, filmar o gesto e a tela em alta taxa de quadros ou usar captura que marque ambos no mesmo relógio. [Fila de entrada no RDS](https://learn.microsoft.com/en-us/windows-server/remote/remote-desktop-services/rds-rdsh-performance-counters/) · [Contadores gráficos RDP](https://learn.microsoft.com/en-us/azure/virtual-desktop/remotefx-graphics-performance-counters) · [Perfis de gravação WPR](https://learn.microsoft.com/en-us/windows-hardware/test/wpt/built-in-recording-profiles)

### Metas propostas para homologação

| Medida | Meta inicial |
| --- | --- |
| Entrada recebida pela IDE até quadro pronto para submissão, com aba em cache | p95 de até 16,7 ms para clique e tecla. Medir separadamente a espera pela apresentação. |
| Clique ou tecla até texto visível em console | p95 de até 50 ms nas abas em cache e na digitação. |
| Clique ou tecla até texto visível no cliente TS | p95 de até 100 ms nas abas em cache e na digitação, com RTT p95 de até 20 ms e um monitor na configuração registrada. Reportar outras condições em série própria. |
| Aba grande aberta a frio | Mostrar a seleção da aba em até 50 ms na medição interna. Medir separadamente o tempo até texto visível e editável. Usar a primeira linha de base para estabelecer esse teto por tamanho. |
| Sessão ociosa e uso prolongado | Editor sem redesenho visual contínuo em repouso. Memória de cache com teto medido. Recuperação, seleção, rolagem, fechamento, atalhos e múltiplas instâncias validados. |

A primeira entrega de código deve acrescentar a medição do clique real. O primeiro candidato a correção é o retorno a abas grandes com cache limitado. A decisão sobre modo gráfico ou ajuste no TS depende da comparação na sessão em que o atraso acontece.
