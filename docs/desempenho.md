# Desempenho do DBear

Relatório local de 28/12/2026. A revisão de digitação e movimento do mouse usa `3c6707b` como referência. As comparações anteriores usam `d968de0`. A meta de 16,7 ms por quadro durante interações continua em aberto no Core i3-2100, com 4 GB e vídeo integrado. As medições abaixo foram feitas em Windows x64, Ryzen 7 8700F com 16 processadores lógicos, 31,38 GiB utilizáveis e GeForce RTX 3060. O Windows informou 179 Hz. O computador de teste tem mais recursos que o alvo.

## Como escolher o modo

Abra o velocímetro na barra inferior. A preferência fica salva no perfil de configurações da aplicação. Os efeitos mudam imediatamente. Reabra o DBear para mudar o renderizador.

| Modo | Preferência gráfica | Atualizações secundárias |
| --- | --- | --- |
| Automático, padrão inclusive ao ler configurações antigas | Usa a opção legada quando há até quatro processadores lógicos disponíveis ou quando um x86-64 não anuncia AVX2. Nos demais casos prioriza WGPU. | Segue a opção selecionada automaticamente. |
| Alto desempenho | WGPU | Animações, cursor piscando e indicador de atividade limitado a 12 Hz. |
| Hardware legado | Glow com OpenGL | Sem transições e sem piscar o cursor. Indicador estático e atualização mais espaçada do tempo decorrido. |

A heurística não identifica a GPU nem mede a qualidade do driver. Para isolar um problema gráfico, inicie com `DBear.exe --glow` ou `DBear.exe --wgpu`. O parâmetro só altera a primeira tentativa gráfica nessa execução. O DBear preserva a sincronização vertical padrão do eframe e não força um adaptador por software. Se a inicialização devolver erro antes de criar a aplicação, tenta o outro renderizador uma vez. Não há repetição da área de trabalho ou de comandos após a inicialização. Uma falha fatal do driver, a ausência de ambos os backends e um travamento do processo ficam fora dessa recuperação.

## Digitação com a árvore e os resultados abertos

Em todos os modos, a janela agrupa movimentos sem botões pressionados sobre a árvore. Dentro da mesma linha, conserva a última posição por até 100 ms. Ao cruzar linhas, a aplicação amostra a posição até 60 vezes por segundo. O cursor do sistema continua livre. A aplicação entrega a posição pendente antes de processar um clique, a roda do mouse ou uma tecla. Arrastar, editar e usar menus ficam fora desse agrupamento. Com WGPU, o DBear solicita uma fila de apresentação de um quadro e mantém a sincronização vertical.

O editor reaproveita as métricas das linhas que não mudaram e usa o índice de caracteres para localizar a edição em UTF-8. No PostgreSQL, as sugestões podem começar no último limite seguro de instrução. No Oracle, a análise mantém o contexto completo dos blocos PL/SQL. Em quadros sem edição, o editor pode reaproveitar a geometria da seleção e pintar apenas as linhas visíveis. A árvore e a grade compartilham o recorte de textos que cabem em suas células.

### Medições da interface completa

O teste `typing_and_hover` usa 1366 × 768, modo Hardware legado, 50 mil tabelas sintéticas com tamanho e uma grade de 100 linhas × 8 colunas. Em cada rodada há 12 quadros de aquecimento, 240 movimentos sobre a árvore e 95 entradas de texto no fim do script. A tabela mostra a mediana dos p50 e p95 em cinco comparações alternadas em release. O tempo inclui o processamento de eventos da sessão simulada, a interface e a tesselação em CPU. Cada evento produz um quadro no teste, sem o agrupamento da janela nativa, a GPU ou a espera pelo monitor.

| Linhas SQL | Digitação antes, p50 / p95 (ms) | Digitação depois | Mouse antes, p50 / p95 (ms) | Mouse depois | Lotes de desenho antes → depois |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 10 | 0,399 / 0,566 | 0,378 / 0,528 | 0,317 / 0,425 | 0,320 / 0,429 | 209 → 34 |
| 1.000 | 0,631 / 0,862 | 0,402 / 0,554 | 0,284 / 0,381 | 0,229 / 0,291 | 210 → 35 |
| 10.000 | 2,824 / 3,361 | 1,496 / 1,801 | 0,540 / 0,731 | 0,325 / 0,391 | 210 → 35 |

Com dez linhas, o custo de CPU de cada quadro do mouse ficou praticamente igual. O ganho nesse caso depende da redução de lotes e da frequência de redesenho. No teste isolado do editor com 10 mil instruções já selecionadas, mover o ponteiro sobre a margem passou de 15,996 para 0,103 ms por quadro na mediana. Criar a seleção, copiar e desfazer ainda passam pelo editor nativo. O primeiro quadro do editor isolado passou de 6,630 para 6,817 ms.

Para repetir os cenários de CPU, execute na raiz do projeto.

```powershell
cargo test --locked --release -p dbear --bin DBear typing_and_hover -- --ignored --nocapture
cargo test --locked --release -p sql-editor --test performance -- --ignored --nocapture --test-threads=1
cargo test --locked --release -p explorer --test navigation hover_and_tessellate -- --ignored --nocapture
```

### Movimento na janela nativa

Em um ensaio separado no Windows, uma janela de teste do DBear em release exibiu o cenário de 10 mil linhas com os efeitos do modo Hardware legado. Foram enviados 125 movimentos por segundo à janela durante três segundos em cada percurso. O ensaio manteve o mouse físico fora da janela e suprimiu os eventos de saída gerados por essa condição apenas no executável de medição. A CPU corresponde ao tempo de processador consumido pelo processo dividido pelo tempo decorrido, com 100% equivalente a um processador lógico.

| Percurso na árvore | CPU com WGPU antes → depois | Passagens do egui por segundo antes → depois |
| --- | ---: | ---: |
| Dentro da mesma linha | 34,97% → 3,65% | 180 → 30 |
| Avanço de 3 px por movimento | 34,98% → 10,44% | 180 → 57 |
| Avanço de 19 px por movimento | 37,06% → 12,00% | 180 → 58 |

Os valores de WGPU são de uma comparação por percurso. As passagens são contagens de um segundo no meio de cada percurso e podem incluir vários redesenhos para uma única posição do mouse. Com Glow, a versão nova também ficou perto de 30 passagens por segundo na mesma linha e 60 no percurso rápido. A taxa de referência com Glow variou entre execuções. Esses ensaios medem o processamento da interface, sem medir a apresentação física dos quadros ou o tempo entre a tecla e a exibição do caractere.

### Verificação em hardware legado

Abra o mesmo script e a mesma grade em cada versão. Mova o mouse dentro de uma linha, depois atravesse várias linhas lentamente e por fim rapidamente. Repita com o script inteiro selecionado. Registre a CPU do processo, a taxa do monitor, a escala, o renderizador, os quadros apresentados e o tempo até a tecla aparecer. Clique com o botão direito durante o movimento, confira o objeto do menu e teste a roda do mouse, seleção de texto, digitação e desfazer. Faça a comparação com os mesmos dados e a mesma resolução.

## Primeira rodada de otimizações

| Área | Custo encontrado | Mudança |
| --- | --- | --- |
| Navegação | A árvore percorria ramos fora da janela. Busca, construção de rótulos e abas ocultas repetiam trabalho. | Projeção das linhas em cache, recorte pelo intervalo visível, identidades de interação estáveis, busca após 160 ms e invalidação por mudança de catálogo ou expansão. A faixa de abas e o menu desenham a faixa visível e revelam a aba ativa ao redimensionar. |
| Atualizações | Indicadores animados, progresso e verificação periódica de estado podiam solicitar trabalho sem mudança visível. | Respostas despertam o egui. Há no máximo oito eventos da sessão principal por passagem e conexão. Indicadores fora da área visível não animam. CSV agrega notificações de progresso. A recuperação agrupa edições e deixa de recapturar snapshots estáveis. |
| Catálogo | Conectar e executar SQL dependiam de uma leitura ampla, com detalhes de todos os objetos. | Os três provedores consultam raízes, grupos, nomes, detalhes e seções separadamente. A árvore solicita as expansões visíveis. O PostgreSQL agenda tamanhos em lotes de até 64 relações visíveis depois de 120 ms sem rolagem. A identidade do objeto é conferida antes de reaproveitar detalhes. |
| Editor | Layout e coloração do arquivo inteiro, reconstrução das sugestões e retenção de histórico depois de fechar abas. | Layout de linhas visíveis com margem, reaproveitamento de trechos e cache sensível a fonte e DPI. Blocos grandes usam um trabalhador de coloração com espera de 100 ms e fila de uma posição. Sugestões solicitam nomes e colunas sob demanda. Fechar a aba libera o estado de edição. |
| Dados | Percorrer colunas ocultas, alocar máscaras por célula e reordenar todo o resultado ao anexar uma página. | Recorte de linhas e busca binária das colunas. Seleção retangular compacta, filtro com espera de 120 ms e etapas de aproximadamente 2 ms, projeção das chaves e ordenação em trabalhador único com uma posição de fila. Páginas ordenadas são intercaladas. Resultados obsoletos são descartados. |
| Arquivos e credenciais | Leitura e gravação de scripts, descoberta dos utilitários de backup, consulta ao cofre e persistência durante a interação. | Tarefas em segundo plano com resposta ao egui. O salvamento confere a identidade e o conteúdo da aba. Preferências sucessivas usam o último estado. A troca de credencial preserva a reversão em caso de erro. A recuperação compartilha textos inalterados entre snapshots e aguarda a gravação normal ao sair. |

### Limites de sessão e de memória

- O explorador usa até uma sessão auxiliar de leitura por perfil quando precisa de metadados. Mantém um pedido em execução por vez e dispensa a sessão após 60 s ociosa. O monitor de sessões continua separado. Isso aumenta a necessidade de conexões no servidor. Se a auxiliar falhar, o editor continua disponível e o aviso orienta usar F5.
- O SQL, os cursores, as operações de escrita e as consultas das páginas do inspetor continuam na sessão do usuário. A auxiliar enxerga o estado confirmado acessível ao login. Ela não herda `SET ROLE`, tabelas temporárias, alterações locais de sessão nem transações abertas. O F5 após uso do editor ou com inspetores abertos e a reconciliação após DDL usam a sessão original. Nesses casos, outro comando da mesma sessão pode aguardar a leitura. O F5 antes do primeiro comando, sem inspetores, volta às raízes sob demanda.
- A busca global também encontra colunas e itens internos. Pode solicitar o catálogo completo, assim como designers com dependências entre esquemas e diagramas do Oracle legado. O custo de construir a primeira projeção continua proporcional ao conteúdo solicitado. O SQL de definição de um objeto é consultado na página correspondente.
- A consulta de detalhes de uma relação reúne colunas, chaves, restrições, índices e outros itens relacionados. Os demais objetos permanecem sem detalhes. Os tamanhos PostgreSQL também podem vir na consulta de um objeto individual.
- A grade conserva a paginação, a exportação CSV e os limites existentes de 32 MiB por consulta e 256 MiB somados, ajustáveis por `DBEAR_QUERY_LIMIT_MIB` e `DBEAR_RESULTS_LIMIT_MIB`. Esses valores contabilizam linhas e células. A memória do processo inclui ainda driver, catálogos, scripts, histórico, fontes, texturas e estruturas auxiliares de ordenação. A grade reutiliza os valores textuais das páginas. Não há uma segunda cópia integral permanente de células formatadas.

## Comparação dos componentes em release

Os valores de tempo estão em milissegundos. p50 é a mediana, p95 é o percentil 95. Componentes têm cargas diferentes e seus tempos não devem ser somados para prever FPS.

| Cenário | Antes | Depois |
| --- | ---: | ---: |
| Explorador, 50 mil tabelas, primeiro passe | 37,425 | 3,422 |
| Rolagem sem filtro, p50 / p95 | 28,137 / 30,980 | 0,070 / 0,118 |
| Rolagem com filtro amplo, p50 / p95 | 33,871 / 35,673 | 0,079 / 0,139 |
| Busca exata já aplicada, p50 / p95 | 12,778 / 14,032 | 0,016 / 0,018 |
| Editor, 10 mil instruções, primeiro quadro | 395,555 | 7,095 |
| Editor aquecido, p50 / p95 | 18,060 / 18,628 | 0,515 / 0,640 |
| Digitação no fim do documento, p50 / p95 | 90,474 / 94,242 | 3,150 / 4,386 |
| Saltos no texto, p50 / p95 | 18,075 / 19,604 | 0,600 / 2,619 |
| Sugestões sobre 50 mil objetos, todas / 111 / nenhuma | 14,490 / 2,472 / 3,412 | 6,833 / 0,966 / 0,630 |
| Grade, 100 mil linhas × 8 colunas, quadro visível, p50 | 0,131 | 0,101 |
| Rolagem da grade, p50 / p95 | 0,166 / 0,191 | 0,133 / 0,157 |
| Selecionar tudo na grade, p50 | 0,973 | 0,011 |
| Filtro sem correspondência, tempo para terminar | 39,018 | 18,178 |
| Ordenação numérica, tempo para terminar | 182,668 | 22,615 |
| Acrescentar mil linhas à grade ordenada | 188,167 | 5,173 |

O explorador usa área de 340 × 600, três aquecimentos, 40 amostras e passos de 120 px por quadro, exceto na busca exata. O relógio cobre o passe egui, excluindo tesselação, GPU e servidor. O custo para aplicar a busca fica fora dos quadros aquecidos. A primeira projeção de uma pesquisa por coluna chegou a cerca de 14 ms em um ensaio.

O editor usa 548.890 bytes, área de 1100 × 660 e tesselação em CPU. Foram 30 quadros aquecidos, 18 entradas de texto e 15 saltos. As medidas do editor e da grade usam a mediana de três comparações alternadas. A grade usa 1280 × 720 e conduz a varredura até a resposta, incluindo a ordenação em segundo plano e excluindo a espera de digitação e a sincronização de vídeo. A maior etapa de varredura observada foi de 2,14 ms. A intercalação de páginas ainda ocorre na interface.

| Processo isolado do teste | CPU antes → depois | Pico de memória residente antes → depois |
| --- | ---: | ---: |
| Editor | 3,109 s → 0,125 s | 313,04 → 18,79 MiB |
| Grade | 3,500 s → 0,438 s | 65,75 → 67,12 MiB |

O teste da grade consumiu 1,37 MiB a mais no pico com as estruturas temporárias. Essas medições incluem o processo de testes e não representam a IDE inteira.

### PostgreSQL com bloqueio confirmado

Em um PostgreSQL 18 descartável em loopback, o teste criou mil tabelas com cinco colunas cada e chave primária. Uma execução em release levou 12,15 ms para as raízes com a abertura da auxiliar, 32,22 ms para o grupo de mil tabelas, 2,45 ms para um lote com um tamanho e 11,76 ms para o detalhe de uma tabela. O pedido de nomes levou 107,14 ms, o de seções 9,84 ms e a leitura completa 283,28 ms. São demandas diferentes medidas na mesma implementação.

Outra sessão manteve um bloqueio exclusivo na tabela. O teste verificou a espera em `pg_locks` e `pg_blocking_pids` e conferiu a resposta `42` no editor antes de liberar o bloqueio. A operação do editor terminou em 6,23 e 5,81 ms em duas execuções. A segunda incluiu abertura de relação com metadados incompletos e verificação da dispensa da conexão auxiliar com relógio de inatividade antecipado. A versão anterior usava a mesma fila para carregar o catálogo e executar o comando. Não há cronômetro comparável para o bloqueio anterior.

## Janela nativa, CPU, GPU e memória

O exemplo `performance` abre uma janela eframe de 1280 × 790 com 200 abas sintéticas, sem ler perfis reais. A cada ciclo, exibe a tela inicial durante sete segundos, alterna abas por quatro, abre e fecha o diálogo de atalhos por quatro e simula uma consulta em execução por quatro. O teste solicita uma atualização por segundo mesmo na fase ociosa. A navegação força redesenhos para medir o custo de cada quadro. Na aplicação normal, a entrada, as respostas de tarefas e os prazos de atualização determinam os redesenhos.

A tabela mostra as últimas execuções de cada configuração. Os tempos de quadro vêm de `frame.info().cpu_usage` e excluem a espera de sincronização vertical. A primeira UI mede do início do exemplo até a primeira chamada da interface. Exclui a recuperação de uma área de trabalho real. A comparação de ThinLTO usou uma revisão intermediária da mesma otimização, antes dos últimos ajustes no fluxo de arquivos e credenciais.

| Configuração | Primeira UI em ms | Abas p50 / p95 em ms | Diálogos p50 / p95 em ms | Quadros em espera |
| --- | ---: | ---: | ---: | ---: |
| Referência WGPU | 358,47 | 0,750 / 1,052 | 0,799 / 1,229 | 41 |
| Atual WGPU | 440,44 | 0,451 / 0,612 | 0,473 / 0,975 | 41 |
| Atual Glow, efeitos normais | 151,67 | 0,744 / 1,131 | 0,567 / 1,193 | 41 |
| Atual Glow, Hardware legado | 261,95 | 0,525 / 0,729 | 0,508 / 1,121 | 9 |
| ThinLTO com WGPU | 565,04 | 0,530 / 0,694 | 0,464 / 0,884 | 41 |

| Configuração | CPU ociosa | CPU em navegação | Maior amostra de GPU 3D | Memória residente ociosa | Pico residente |
| --- | ---: | ---: | ---: | ---: | ---: |
| Referência WGPU | 0% | 19,7–27,3% | 10% | 158,0–158,4 MiB | 183,8 MiB |
| Atual WGPU | 0–1,51% | 13,6–24,2% | 9% | 197,4–197,5 MiB | 223,5 MiB |
| Glow, efeitos normais | 0% | 19,6–34,3% | 52% | 71,6–72,1 MiB | 79,1 MiB |
| Glow, Hardware legado | 0–1,51% | 12,0–24,0% | 25% | 130,7–131,1 MiB | 137,8 MiB |
| ThinLTO com WGPU | 0–1,49% | 19,6–22,6% | 3% | 198,5–198,8 MiB | 225,0 MiB |

A CPU é o tempo do processo dividido pelo tempo transcorrido e expresso em percentual de um processador lógico. O script amostra o processo a cada 750 ms mais o tempo de consulta ao Windows. A tabela considera a faixa de 2 a 7 segundos para ociosidade e de 9 a 15 segundos para navegação. A GPU é a maior leitura inteira de um mecanismo 3D atribuído ao processo pelo Windows. O pico de memória vem de `PeakWorkingSet64`. As amostras não medem VRAM, energia, atraso físico do clique ou apresentação pelo monitor.

Houve variação entre execuções, inclusive com outros testes e compilações em paralelo. Em outro par WGPU, os picos residentes foram 183,9 e 184,5 MiB. Em um par anterior, ambos chegaram a 224,1 MiB. A referência já tinha baixo consumo ocioso. Não há evidência consistente de economia de RAM nem de inicialização mais rápida com WGPU. Glow abriu com menos memória nas execuções observadas, mas chegou a exigir mais GPU na navegação. Isso motivou manter os dois caminhos e permitir escolha manual.

Em cinco ciclos WGPU, cerca de 95 s, as últimas amostras de memória residente em cada ciclo foram 162,8, 162,7, 162,6, 162,1 e 162,9 MiB. O pico foi 184,1 MiB. É um ensaio curto. Falta acompanhar uma jornada completa com conexões, edições, cancelamentos e reaberturas.

Uma repetição final dos testes isolados registrou p50 / p95 de 0,066 / 0,106 ms na rolagem do explorador, 3,448 / 5,596 ms na digitação e 0,130 / 0,166 ms na rolagem da grade. A ordenação numérica levou 21,539 ms na mediana. A maior etapa medida de preparação foi de 2,041 ms. O tempo para concluir a operação inclui a execução fora da interface.

## Compilação e compatibilidade

| Binário Windows x64 | Bytes |
| --- | ---: |
| Referência em release | 38.277.632 |
| Release atual com dois renderizadores | 39.532.544 |
| Experimento ThinLTO | 40.734.720 |

O executável local cresceu 1.254.912 bytes em relação à referência. Mantive o perfil release padrão. ThinLTO produziu um binário maior e não mostrou vantagem uniforme em CPU ou memória. O eframe 0.38.1 continua com recursos padrão desativados e recebeu a opção Glow junto de WGPU. Fontes, integração de área de transferência e suporte a janelas existentes continuam disponíveis. O aplicativo conserva o carregamento de fontes e da textura da marca uma vez por contexto.

O alvo inspecionado foi `x86_64-pc-windows-msvc` com CRT estático e CPU x86-64 genérica. A inspeção de `rustc`, da configuração Cargo e das opções dos compiladores nativos não encontrou AVX2 obrigatório. O script de build da aplicação rejeita `target-cpu=native` e extensões obrigatórias como AVX, AVX2 e AVX-512 no release desse alvo. A detecção de AVX2 em Automático apenas escolhe um modo de funcionamento. As bibliotecas ring e AWS-LC incluem rotinas especializadas escolhidas em execução. O ODPI-C é compilado como C. A inspeção não cobre todo código gerado nem substitui o teste físico com CPU sem AVX2. O cliente OCI x64 e os utilitários externos PostgreSQL também precisam ser compatíveis com a máquina em uso.

## Como repetir

Use uma cópia da mesma base e a mesma resolução, escala, taxa de atualização e política de energia. Separe medições com cache frio e aquecido. Para comparar versões, mantenha duas árvores Git com diretórios de build separados. Use o mesmo roteiro nas duas versões e alterne a ordem das execuções. Para repetir a referência anterior à existência dos benchmarks, copie somente os cenários de medição, adaptando as chamadas de teste ao contrato anterior. A grade antiga termina a ordenação de forma síncrona. O exemplo anterior não tem a escolha de modo nem Glow.

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test --locked -p explorer --release --test navigation -- --ignored --nocapture
cargo test --locked -p sql-editor --release --test performance -- --ignored --nocapture
cargo test --locked -p sql-editor --release --lib large_catalog -- --ignored --nocapture
cargo test --locked -p data-grid --release grid_workload -- --ignored --nocapture
cargo build --locked --release --bin DBear --example performance
.\scripts\measure-ui.ps1 -Renderer wgpu
.\scripts\measure-ui.ps1 -Renderer glow
.\scripts\measure-ui.ps1 -Renderer glow -Legacy
.\scripts\measure-ui.ps1 -Renderer wgpu -Repeat 5
```

Para o ensaio mais longo, use `-Repeat 190` para cerca de uma hora ou `-Repeat 500` para cerca de 2 h 38 min. Para comparar ThinLTO, em uma sessão PowerShell separada, execute os comandos abaixo.

```powershell
$env:CARGO_PROFILE_RELEASE_LTO = 'thin'
cargo build --locked --release --target-dir target/lto --bin DBear --example performance
.\scripts\measure-ui.ps1 -Renderer wgpu -Executable .\target\lto\release\examples\performance.exe
```

Com Docker e bancos descartáveis em loopback, execute os testes de integração. Ajuste o caminho do [Oracle Instant Client para Windows x64](https://www.oracle.com/database/technologies/instant-client/winx64-64-downloads.html) quando usar o driver legado. O cliente 19.33 foi usado apenas nesta validação local.

```powershell
.\scripts\test-oracle.ps1 -OracleImage gvenzl/oracle-free:23-full-faststart -ReleaseChecks -Desktop
.\scripts\test-oracle.ps1 -LegacyClient 'C:\Oracle\instantclient_19_33' -Desktop
.\scripts\test-oracle-tcps.ps1
```

O fluxo `-ReleaseChecks` inclui a regressão de catálogo bloqueado. Para cronometrá-la em release isoladamente, use exclusivamente um PostgreSQL descartável em `127.0.0.1` com `PGHOST`, `PGPORT`, `PGUSER`, `PGDATABASE`, `PGPASSWORD` e `PGSSLMODE=disable`. O teste cria e remove um esquema e mil tabelas. O teste de backup requer `DBADMIN_PG_BIN` apontando para os utilitários compatíveis. O exemplo gráfico de autocomplete usa `public.tbvideos(id integer primary key, titulo text)`.

```powershell
cargo test --locked -p dbear --release --bin DBear postgres_catalog_lock -- --ignored --nocapture
cargo test --locked -p restgo-postgres --test sessions --test backup -- --ignored --test-threads=1
cargo run --locked --release --example smoke
$env:DBADMIN_SMALL = '1'
cargo run --locked --release --example smoke
Remove-Item Env:DBADMIN_SMALL
$env:DBADMIN_TEST_COMPLETION = '1'
cargo run --locked --release --example smoke
```

### Cobertura executada

A suíte padrão passou com 292 testes. Os 64 casos opcionais foram executados por grupo, com bancos e ferramentas adequados, em diferentes etapas da implementação. Os logs de aprovação foram conferidos pelo nome de cada teste. A checagem de formatação, o Clippy em todos os alvos com avisos tratados como erros e a compilação release passaram.

- PostgreSQL 18 em Docker, com catálogo, cursores, edição, conflitos, transações, chaves, controles de sessão, cancelamento, backup e restauração, CSV e designers. O exemplo nativo validou consulta, cancelamento de `pg_sleep`, execução seguinte e autocomplete.
- Oracle Free 23 com o driver nativo e XE 11gR2 com OCI. Foram exercitados fragmentos de catálogo, permissões, consultas, edição, transações, cancelamento, monitor, inspetores, diagrama e Data Pump. O roteiro gráfico passou nos dois tamanhos de janela. Também passaram TCPS com validação da CA e nome de servidor e o uso simultâneo de PostgreSQL e Oracle.
- Cofre de credenciais do Windows, falha e recuperação de referência salva, troca e reversão, gravação de preferências e recuperação da área de trabalho. Os testes de download e reutilização dos utilitários, consulta ao feed público e `scripts/test-windows-update.ps1` passaram com arquivos de teste.
- Testes de interação egui cobrem foco e geometria de abas, pesquisa e expansão fora da tela, mudança de DPI, seleção, desfazer/refazer, paginação, filtro e ordenação concorrentes. Os benchmarks de tempo ficam separados dos testes funcionais para evitar que máquinas de CI distintas determinem um limite absoluto.

### Critério para as próximas versões

Registre p50, p95, picos, CPU, GPU, memória e tempo até o primeiro quadro para cada backend. Investigue regressões repetíveis no mesmo equipamento. Mantenha o teste funcional que executa SQL com a leitura de metadados bloqueada e as verificações de paginação, seleção, transações e integridade. Ao homologar no i3-2100 ou equivalente, meça apresentação de quadros e latência de entrada com o driver da máquina. Verifique a meta de 60 FPS quando houver interação e de baixo uso de CPU em repouso. Não use somente a duração do passe em CPU para aprovar essas metas.

### Limitações e próximos passos

1. O editor mantém o texto integral para o contrato de edição do egui. Linhas individuais extremas, seleção total, histórico e acessibilidade podem aumentar o custo. Avaliar um buffer por trechos se perfis reais confirmarem o gargalo.
2. Uma célula excepcionalmente grande pode ultrapassar a duração prevista de uma etapa de filtro. A intercalação e a construção inicial de índices ainda merecem medição em máquinas com pouca memória. Uma ordenação já iniciada pode terminar após o fechamento da aba e sua resposta será descartada.
3. A abertura inicial das configurações e da área de trabalho antecede a janela. O carregamento de fontes do sistema ocorre na criação da interface. Os seletores nativos de arquivos continuam modais. O encerramento forçado pode precisar aguardar o gravador de recuperação. Ainda há trabalho síncrono nesses pontos.
4. Medir separadamente disco rígido, rede com latência, catálogos reais de dezenas de milhares de objetos, sessões com limites baixos e várias horas de trabalho. Avaliar dividir consultas de catálogo completo e refinar invalidação após DDL. A medição local não quantificou contenção de cada mutex, tempo de GPU por quadro ou bytes transferidos para a GPU.
5. Os dois backends foram exercitados em hardware moderno. A troca automática por falha real do driver e o desempenho em i3 com vídeo integrado permanecem sem homologação. Nenhuma versão foi assinada, publicada ou implantada.

## Arquivos modificados

| Diretório | Arquivos alterados ou adicionados |
| --- | --- |
| Raiz | `Cargo.lock`, `Cargo.toml`, `README.md` |
| `crates/app` | `build.rs`, `examples/performance.rs`, `examples/smoke.rs`, `examples/smoke/oracle.rs`, `src/backup.rs`, `src/catalog_reader.rs`, `src/catalog_reader_tests.rs`, `src/csv_export.rs`, `src/data_pump.rs`, `src/designer/test_db.rs`, `src/designer/window.rs`, `src/desktop.rs`, `src/main.rs`, `src/model.rs`, `src/object.rs`, `src/pg_tools.rs`, `src/preferences.rs`, `src/provider.rs`, `src/provider_tests.rs`, `src/recovery.rs`, `src/recovery_tests.rs`, `src/script_file.rs`, `src/session_monitor.rs`, `src/workspace.rs` |
| `crates/data-grid` | `src/edit.rs`, `src/lib.rs`, `src/order.rs`, `src/order/tests.rs`, `src/performance.rs`, `src/selection.rs`, `src/tools.rs` |
| `crates/database` | `src/lib.rs`, `src/metadata.rs` |
| `crates/explorer` | `src/lib.rs`, `src/menu.rs`, `src/menu/inspect.rs`, `src/projection.rs`, `tests/navigation.rs` |
| `crates/oracle` | `src/catalog.rs`, `src/legacy/catalog.rs`, `src/legacy/mod.rs`, `src/lib.rs`, `src/pump.rs`, `tests/common/mod.rs`, `tests/legacy.rs`, `tests/native.rs` |
| `crates/postgres` | `src/backup.rs`, `src/catalog.rs`, `src/catalog.sql`, `src/lib.rs` |
| `crates/settings` | `src/lib.rs` |
| `crates/sql-editor` | `src/brackets.rs`, `src/completion.rs`, `src/completion_tests.rs`, `src/dialect.rs`, `src/layout.rs`, `src/layout/tests.rs`, `src/lib.rs`, `src/metadata.rs`, `src/metadata/tests.rs`, `src/navigation.rs`, `src/popup.rs`, `src/syntax.rs`, `src/tools.rs`, `tests/performance.rs` |
| `crates/theme` | `src/lib.rs` |
| `crates/ui` | `src/connection.rs`, `src/lib.rs` |
| `docs` | `LEIA-ME.txt`, `desempenho.md`, `homologacao.md` |
| `scripts` | `measure-ui.ps1`, `test-oracle.ps1` |
