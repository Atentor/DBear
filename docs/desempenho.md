# Desempenho do DBear

## Critério de validação

O alvo é um PC com processador de segunda geração, como o Core i3-2100, 4 GB de RAM e vídeo integrado. A validação da fluidez nesse equipamento está pendente. Os testes funcionais permitem verificar o trabalho que a IDE evita, mas só o uso no equipamento alvo permite avaliar a demora entre a tecla e a exibição da letra. Os tempos da máquina de desenvolvimento ficam fora desse critério.

## Resposta da interface

O DBear usa o GDI do Windows para exibir a interface em sessões locais e remotas. Consulte **Ajuda → Renderização** para conferir a sessão e o modo de desenho. A IDE ignora a preferência de desempenho de versões anteriores e deixa de gravá-la ao salvar as configurações. A escolha do driver Oracle continua independente.

- Na tela inicial, nas barras, nas abas e na grade, a janela guarda a posição mais recente enquanto o ponteiro continua sobre o mesmo controle.
- O realce da barra de abas acompanha a entrada, a saída e a passagem entre o título e o botão de fechar. Ao cruzar outros controles, o realce pode aguardar uma pausa de 48 ms. Sair de uma dica aberta fecha a dica imediatamente.
- Cliques, teclas e rolagem recebem a última posição antes da ação. Arrastes com botão pressionado, modificadores, menus, sugestões SQL e janelas de diálogo continuam com tratamento direto. As dicas mantêm a espera de meio segundo e agendam o próximo desenho para esse prazo.
- No Explorador, passar o mouse pelas conexões, pelos intervalos entre elas e pela área vazia abaixo mantém a última posição sem agendar redesenhos. A seleção continua destacada. Clique com o botão direito na conexão para ver os detalhes do perfil.
- Na árvore de objetos de uma conexão expandida, a janela encaminha o início do movimento para fechar uma dica e a posição mais recente após uma pausa de 100 ms. Enquanto o ponteiro se move, a árvore dispensa o destaque por linha e as dicas. Uma ação como clique, tecla ou rolagem recebe a posição atual imediatamente.
- Na área de texto SQL, o sistema desenha o cursor do mouse. Com o ponteiro em forma de I, sem ações ou sobreposições, a janela guarda a posição mais recente sem agendar um desenho. Seleção, menus e atalhos com modificadores continuam recebendo os movimentos necessários.
- Cada passo discreto da roda move a área de uma vez. Os gestos em pixels do touchpad e o zoom continuam com o tratamento próprio. As barras de rolagem têm largura fixa. O cursor de texto e o indicador de atividade ficam estáticos. A duração da consulta é atualizada em segundos e a chegada da resposta desperta a interface.
- A janela processa cada letra ao pressionar a tecla. Quando a soltura de uma tecla de caractere não altera o texto, a janela a entrega junto com o próximo evento ou desenho, antes de processá-lo.

### GDI no Windows x64

A interface do DBear requer Windows e usa exclusivamente GDI. A CPU desenha texto, ícones e formas na memória do processo. O GDI copia os pixels para a janela. O Windows controla a composição da área de trabalho e o envio pelo RDP. Abra o `DBear.exe` diretamente e confira **GDI · CPU (software)** em **Ajuda → Renderização**.

Em atualizações da IDE, o desenho compara as malhas do quadro atual com as do anterior. Só recompõe a região afetada e apresenta a faixa de linhas correspondente. Um quadro idêntico dispensa a cópia. A IDE mantém uma imagem completa para atender às repinturas solicitadas pelo Windows. Mudanças de tamanho, escala, cor de fundo ou textura podem exigir reconstrução completa. Enquanto a janela está minimizada, as notificações dos bancos e o salvamento continuam sendo processados.

Ao pressionar o título, a barra e o editor já exibem a nova aba. A tentativa de conexão automática por credencial salva aguarda a confirmação do clique. Se o gesto virar um arraste, a IDE restaura a seleção anterior. O botão de fechar e o menu de contexto continuam independentes. Vários atalhos **Ctrl+Tab** e **Ctrl+Shift+Tab** recebidos no mesmo lote levam ao destino final sem preparar os editores intermediários.

O rasterizador reaproveita a imagem da janela e guarda as malhas entregues pelo egui para a comparação seguinte. Assim evita duplicar os vetores de vértices e índices. Em 320 quadros sintéticos, os pixels e as faixas de linhas a atualizar coincidiram com os da versão anterior. Em um ensaio com 51 malhas, a alteração do recorte de 50 delas passou de 100 alocações por quadro para zero após o primeiro quadro. Essa contagem cobre apenas `render_damage` e exclui a construção das malhas pelo egui.

Para avaliar a resposta no seu ambiente, siga o [roteiro de medição de fluidez](fluidez.md). As comparações com outros renderizadores servem como referência histórica.

### Tamanho da versão exclusiva para GDI

A compilação para Windows x64 deixou de incluir o eframe, WGPU e OpenGL. A tabela compara o commit `64f4a1d`, que já usava GDI por padrão, com a versão exclusiva para GDI em 30/12/2026. As duas versões usaram o perfil release do MSVC e o mesmo empacotador local.

| Medida | Antes | Somente GDI | Redução |
| --- | ---: | ---: | ---: |
| `DBear.exe` em bytes | 43.186.688 | 35.265.024 | 18,3% |
| `DBear-portable.zip` em bytes | 16.662.489 | 13.715.253 | 17,7% |
| Pacotes, incluindo o DBear | 296 | 246 | 16,9% |

A contagem usa os pacotes distintos de `cargo tree --locked -p dbear --target x86_64-pc-windows-msvc --edges normal`. Exclui dependências exclusivas de testes e de compilação. O tamanho em disco e a contagem de pacotes não medem a latência no cliente remoto.

### Resposta das abas em GDI

Uma bancada local em 30/12/2026 comparou a primeira versão GDI com a atualização parcial e a seleção ao pressionar. O teste usou Windows x64 em release, Core i3-2100, janela de 1920 × 1080 a 100% parcialmente fora da tela, sete abas de mil linhas de SQL e três perfis fictícios sem conexão. Cada série teve 30 alternâncias entre as duas primeiras abas.

| Medida em GDI | Versão inicial | Versão otimizada |
|---|---:|---:|
| Mediana até realçar a aba | 56,8 ms | 1,4 ms |
| Percentil 95 até realçar a aba | 63,8 ms | 2,2 ms |
| Mediana do início do clique até exibir o novo editor | 85,4 ms | 5,7 ms |
| Percentil 95 do início do clique até exibir o novo editor | 102,0 ms | 14,2 ms |
| CPU do processo durante as trocas | 5,55% | 1,21% |

O teste enviou movimentos a cada 155 ms. Na série de cliques, manteve o botão pressionado por 75 ms e aguardou 150 ms após cada liberação. O tempo começa no envio do movimento ou do pressionamento ao manipulador nativo e termina no retorno da apresentação do primeiro quadro com o alvo correto. A principal diferença no clique vem de antecipar a seleção. Medindo a partir do evento que efetiva a troca em cada versão, a mediana do diagnóstico passou de 10,3 ms após soltar para 6,3 ms após pressionar.

Em uma varredura contínua de 240 movimentos com intervalo de 8 ms pela barra, a versão inicial produziu 4 quadros do egui e a nova produziu 87. A CPU medida ficou em 0,35% e 0,52%, respectivamente. A maior frequência mantém o realce em dia. O GDI pode dispensar a cópia de quadros idênticos. A CPU usa os quatro processadores lógicos como 100% e os valores abaixo de 1% têm baixa precisão. Os tempos locais não incluem a apresentação no monitor nem o transporte pelo RDP.

### Comparação histórica entre GDI e DirectX por software

Em 30/12/2026, uma bancada temporária no Core i3-2100 comparou os dois modos com o mesmo filtro de mouse. A janela de teste em release x64 tinha 1280 × 790 pixels, escala de 100%, moldura do Windows, três perfis fictícios e sete abas com `select 42;`. A janela ficou parcialmente fora da tela. Nenhum banco estava conectado. Foram duas rodadas em ordem invertida, sem compilação simultânea.

| Medida | Dx12 com Microsoft Basic Render Driver | GDI com DBear 2D |
|---|---:|---:|
| CPU do processo ao atravessar as conexões | 12,55% a 13,77% | 0,17% a 0,52% |
| Quadros no percurso sobre as conexões | 3 | 3 |
| Mediana da duração dos quadros durante a troca de abas | 106,4 a 106,8 ms | 3,8 a 3,9 ms |

O manipulador nativo recebeu 240 movimentos a intervalos de 8 ms, com 320 ms adicionais para o último realce. A CPU foi estimada pelo tempo do processo dividido pelo tempo decorrido e pelos quatro processadores lógicos. Valores abaixo de 1% têm baixa precisão. Cada rodada alternou duas abas com 12 cliques sintéticos espaçados por 550 ms, produzindo 36 quadros. O tempo por quadro soma a preparação da interface e o tempo até o retorno do renderizador, incluindo quadros posteriores ao clique. A apresentação pode ser assíncrona. Essa medida não indica o tempo do clique até a imagem aparecer no cliente remoto.

Uma terceira rodada coincidiu com uma compilação em parte do teste. A CPU sobre as conexões ficou em 10,98% com Dx12 e 0,35% com GDI. As medianas durante a troca de abas foram 113,3 ms e 5,2 ms, respectivamente.

### Digitação e abas abertas

Em edições de uma linha visível que preservam as dimensões do texto, o editor reaproveita as posições das linhas e atualiza a coloração até o próximo limite seguro de instrução. Mudanças de estrutura, zoom ou altura podem provocar uma recomposição completa. O estado de alteração é calculado por revisão do texto e do original. Voltar ao conteúdo original pelo histórico limpa esse estado.

As sugestões automáticas guardam até 128 opções por vez. Digite mais para restringir as opções ou pressione **Ctrl+Espaço** para abrir a lista completa. Uma busca com poucos resultados ainda pode examinar o catálogo inteiro.

O histórico de desfazer tem uma meta de 8 MiB por aba para as cópias do SQL. Arquivos maiores podem reter menos etapas de desfazer. O editor mantém espaço para pelo menos duas cópias, de modo que arquivos muito grandes e cópias temporárias podem ultrapassar essa meta. A preparação visual das abas inativas tem um orçamento estimado de 24 MiB por janela. Ao atingir o limite, a janela libera as preparações menos recentes e mantém o texto, a seleção, a rolagem e o histórico das abas.

A recuperação de sessão e a gravação de scripts recebem uma referência imutável ao texto de cada revisão. Uma edição posterior preserva a revisão que o worker está gravando. Se houver entrada do usuário perto da verificação periódica de cinco segundos, a captura aguarda uma pausa de 80 ms, com adiamento de até 250 ms em relação ao prazo. Fechar a IDE continua solicitando a gravação final.

O [diagnóstico opcional](fluidez.md) registra as etapas entre a entrada nativa e o fim do desenho, além do tipo de sessão e da memória privada do processo. Para medir o atraso percebido pelo usuário em TS, registre também a ação e a imagem no cliente remoto.

### Catálogos e resultados

O Explorador agrupa sequências de objetos fechados em intervalos e desenha as linhas visíveis. O processamento de eventos das sessões e do catálogo alterna entre as conexões e cede a interface entre eventos completos. A grade na ordem original do SQL dispensa um vetor com todos os números de linha. Ordenar e filtrar podem exigir esse índice. Ao receber novas páginas em uma grade grande e ordenada, a interface calcula em fatias onde inserir as linhas e publica a nova ordem junto com os ajustes da seleção. A edição guarda os valores originais das células alteradas e recompõe o registro original ao salvar para conferir conflitos. Marcar uma exclusão conserva a linha na página sem duplicá-la.

### Verificação funcional

Os testes exercitam mil movimentos consecutivos dentro de cada área passiva. No texto e dentro da região estável de um controle, nenhuma posição precisa ser encaminhada até a ação seguinte. Na árvore de objetos, o teste encaminha o início do movimento e a posição final. Outros testes verificam a travessia imediata entre abas, a entrega da posição final antes do clique e a restauração da seleção ao arrastar. Atualizações de consultas, mudanças de geometria e outros eventos ainda podem gerar quadros.

O teste `sweeping_profiles_and_empty_space` monta três perfis Oracle fictícios recolhidos e uma aba SQL. Depois de posicionar o mouse no primeiro perfil, simula 1.000 movimentos verticais sobre os perfis, os intervalos e a área vazia. Por fim, verifica se a posição mais recente chega antes do clique e se o terceiro perfil é selecionado.

Na compilação release para Windows x64, o filtro encaminhou 128 movimentos ao egui na revisão `f53ba16` e nenhum após o ajuste. O ensaio usa o filtro de eventos nativos e o layout da interface sem abrir uma sessão de banco ou uma janela gráfica. A contagem mede os eventos encaminhados durante o percurso. A medição de CPU e latência no TS requer uma sessão remota.

Com o editor, a árvore e a grade visíveis, um teste avança o relógio simulado da interface após o último movimento. Ele verifica nos temas claro e escuro que os elementos visuais em repouso param de solicitar novos desenhos. A recuperação periódica e os eventos dos servidores são independentes desse teste.

Para repetir os testes de movimento, clique, arraste, dicas e atalhos sem abrir a janela nativa, execute na raiz do projeto.

```powershell
cargo test --locked -p dbear --bin DBear -- native::tests interaction_tests desktop::tests::hover_region
```

### Histórico do movimento do mouse com DirectX por software

Em 30/12/2026, uma bancada temporária em console local comparou a versão com a otimização dos perfis recolhidos e a versão com o agrupamento adicional ao cruzar controles. A janela nativa em release x64 tinha 1280 × 790 pixels, escala de 100%, três perfis fictícios, sete abas SQL e nenhum banco conectado. No Core i3-2100, o modo automático da época escolheu OpenGL na Intel HD Graphics 2000. Na rodada de diagnóstico com WGPU, a máquina usou DX12 com Microsoft Basic Render Driver e registrou o dispositivo como CPU.

Cada trecho recebeu 240 movimentos sintéticos no manipulador nativo do DBear, com intervalo programado de 8 ms, seguido de 320 ms de espera. A tabela mostra uma rodada por versão **com renderização por CPU**. A porcentagem usa o tempo de CPU do processo dividido pelo tempo decorrido e pelos quatro processadores lógicos. Os quadros são contados pelo egui. O trabalho de um quadro lento pode terminar no trecho seguinte.

| Percurso | CPU antes | CPU depois | Quadros antes | Quadros depois |
| --- | ---: | ---: | ---: | ---: |
| Barra de ferramentas | 65,2% | 16,9% | 19 | 6 |
| Abas | 81,4% | 10,8% | 20 | 4 |
| Travessia entre painéis | 84,1% | 32,9% | 20 | 6 |

Essas medições locais registram o custo do Microsoft Basic Render Driver naquela versão. O GDI atual recebe a imagem já desenhada pelo DBear.

### Movimento do mouse na janela do Windows em versões anteriores

O ensaio local comparou o código da área de trabalho antes e depois do ajuste de movimento, em release para Windows x64, com WGPU, Ryzen 7 8700F, GeForce RTX 3060 e escala de 100%. A janela de 1366 × 768 mostrou a tela inicial sem perfis ou uma sessão simulada com 50 mil tabelas, 10 mil linhas SQL e uma grade de 100 linhas × 8 colunas.

Uma rotina temporária de teste enviou à própria janela 375 mensagens de movimento em três segundos, a intervalos de 8 ms. A amostra incluiu mais 300 ms para o último realce. O teste ignorou as mensagens de saída produzidas pelo mouse físico fora da janela. Essa exceção existiu apenas na medição. A CPU inclui a rotina de envio e equivale ao tempo de processador do processo dividido pelo tempo transcorrido, com 100% representando um processador lógico. As contagens são passagens do egui e podem incluir mais de uma passagem por movimento.

Medianas de três rodadas, alternando a ordem dos dois executáveis.

| Percurso | CPU antes | CPU depois | Passagens antes | Passagens depois |
| --- | ---: | ---: | ---: | ---: |
| Área vazia do painel lateral | 13,73% | 0,95% | 545 | 6 |
| Tela inicial | 15,62% | 2,37% | 545 | 6 |
| Barra de título | 14,68% | 1,42% | 545 | 6 |
| Barra de ferramentas | 27,46% | 0,95% | 561 | 6 |
| Grade de resultados | 22,73% | 1,89% | 545 | 9 |
| Editor SQL | 3,79% | 0,95% | 75 | 6 |
| Árvore do Explorador | 1,42% | 1,42% | 9 | 9 |
| Travessia entre painéis | 20,83% | 0,95% | 414 | 9 |

Na árvore, o filtro anterior já evitava o redesenho contínuo. Em repouso, as duas versões fizeram zero passagens. Mesmo sem enviar mensagens, a rotina de medição acordava a cada 8 ms e o processo registrou de 0% a 1,89% de CPU. Diferenças pequenas nessa faixa são inconclusivas. O ensaio mede movimento sem botões pressionados. A latência física de entrada, a apresentação no monitor e o desempenho no Core i3 continuam sem medição.

## Histórico de medições anteriores

Os registros abaixo descrevem versões anteriores em Windows x64, Ryzen 7 8700F e GeForce RTX 3060. As referências eram `3c6707b` e `d968de0`. A janela então amostrava o movimento entre linhas em até 60 posições por segundo. Essa política foi substituída. Os resultados históricos não indicam a fluidez da versão atual em hardware de segunda geração.

### Medições da interface completa

O teste `typing_and_hover` usa 1366 × 768, efeitos desativados, 50 mil tabelas sintéticas com tamanho e uma grade de 100 linhas × 8 colunas. Em cada rodada há 12 quadros de aquecimento, 240 movimentos sobre a árvore e 95 entradas de texto no fim do script. A tabela mostra a mediana dos p50 e p95 em cinco comparações alternadas em release. O tempo inclui o processamento de eventos da sessão simulada, a interface e a tesselação em CPU. Cada evento produz um quadro no teste, sem o agrupamento da janela nativa, a GPU ou a espera pelo monitor.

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

Em um ensaio separado no Windows, uma janela de teste do DBear em release exibiu o cenário de 10 mil linhas com os efeitos desativados. Foram enviados 125 movimentos por segundo à janela durante três segundos em cada percurso. O ensaio manteve o mouse físico fora da janela e suprimiu os eventos de saída gerados por essa condição apenas no executável de medição. A CPU corresponde ao tempo de processador consumido pelo processo dividido pelo tempo decorrido, com 100% equivalente a um processador lógico.

| Percurso na árvore | CPU com WGPU antes → depois | Passagens do egui por segundo antes → depois |
| --- | ---: | ---: |
| Dentro da mesma linha | 34,97% → 3,65% | 180 → 30 |
| Avanço de 3 px por movimento | 34,98% → 10,44% | 180 → 57 |
| Avanço de 19 px por movimento | 37,06% → 12,00% | 180 → 58 |

Os valores de WGPU são de uma comparação por percurso. As passagens são contagens de um segundo no meio de cada percurso e podem incluir vários redesenhos para uma única posição do mouse. Com Glow, a versão nova também ficou perto de 30 passagens por segundo na mesma linha e 60 no percurso rápido. A taxa de referência com Glow variou entre execuções. Esses ensaios medem o processamento da interface, sem medir a apresentação física dos quadros ou o tempo entre a tecla e a exibição do caractere.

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
- O SQL, os cursores, as escritas e as páginas do inspetor continuam na sessão do usuário. No PostgreSQL, o F5 após uso do editor ou com inspetores abertos e a reconciliação após DDL usam essa sessão para enxergar mudanças ainda sem commit, objetos temporários e configurações locais. Outro comando da mesma sessão pode aguardar essa leitura.
- No Oracle, o F5 e a atualização após DDL usam a auxiliar mesmo com uma transação aberta. A árvore mantém o catálogo anterior até receber as raízes, os grupos expandidos e os detalhes solicitados pelas abas e pelo Explorador. Durante essa troca, as duas versões ocupam memória. O [diagnóstico do catálogo Oracle](oracle-legado.md#catálogo-do-explorador) explica como medir cada consulta.
- A busca global também encontra colunas e itens internos. No Oracle, ela consulta nomes e identifica os objetos com filhos correspondentes. Só pede os detalhes necessários à área visível. O designer carrega os tipos e as tabelas escolhidas e o diagrama legado usa as tabelas envolvidas nas relações. No PostgreSQL, a busca e o designer podem solicitar o catálogo completo.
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

## Catálogo Oracle com 8.000 objetos

Comparei a revisão `eb7454b` com a leitura por escopo nos mesmos bancos descartáveis em Docker local. O esquema tinha 2.000 tabelas, 8.000 colunas, 2.000 índices de chave primária, 2.000 procedures e 2.000 triggers. Os tempos abaixo medem o provedor em modo debug, do envio até a resposta, sem login ou desenho da janela. São medianas de três leituras, exceto pela única tentativa de leitura completa que expirou no XE.

| Banco e leitura | Antes | Depois |
|---|---:|---:|
| XE 11.2.0.2 com OCI 19.33, esquemas | 80,70 ms | 79,57 ms |
| XE, grupo de 2.000 tabelas | 26,21 ms | 18,85 ms |
| XE, detalhes de uma tabela | 1.322,68 ms | 109,82 ms |
| XE, nomes de todos os objetos | 256,23 ms | 261,37 ms |
| XE, catálogo completo | Expirou em 61,16 s | 4,17 s |
| Free 23.26.4 com driver nativo, catálogo completo | 42,58 s | 379 ms |

No XE, `V$SQL` registrou 60,323 s e zero linhas para a consulta que verificava a chave primária com um `EXISTS` correlacionado por coluna. A versão atual lê as chaves junto com as restrições. A mediana da consulta das 8.000 colunas em `USER_TAB_COLS`, incluindo a decodificação, caiu para 827 ms. A consulta global de nomes continuou com custo semelhante e só é solicitada quando necessária.

Na execução de 4,17 s no XE, o log registrou os seguintes tempos para as principais consultas. As restrições foram a parte mais cara dessa leitura. Abrir a pasta **Tabelas** dispensa todas as consultas de detalhes abaixo.

| Consulta | Linhas | Execução | Leitura e decodificação | Total |
|---|---:|---:|---:|---:|
| `ALL_USERS` | 5 | 102,03 ms | 0,03 ms | 102,05 ms |
| `ALL_OBJECTS` | 8.000 | 51,18 ms | 81,14 ms | 132,32 ms |
| `USER_TABLES` e `USER_TAB_COMMENTS` | 2.000 | 658,97 ms | 173,26 ms | 832,23 ms |
| `USER_TAB_COLS` e comentários | 8.000 | 0,85 ms | 826,65 ms | 827,49 ms |
| `USER_CONSTRAINTS` e `USER_CONS_COLUMNS` | 2.000 | 1.456,37 ms | 19,64 ms | 1.476,01 ms |
| `ALL_INDEXES` | 2.000 | 476,38 ms | 15,28 ms | 491,67 ms |
| `ALL_TRIGGERS` | 2.000 | 284,34 ms | 16,37 ms | 300,70 ms |

Os tempos de catálogo completo servem para comparar as consultas. O F5 do Explorador pede os esquemas, os grupos expandidos e os detalhes necessários. No teste `oracle_reader_roundtrip` com transação aberta, o editor obteve a primeira página de um `SELECT` em 3,08 ms no XE e em 4,37 ms no Free, com a atualização ainda em curso. São medições pontuais. O teste executou um segundo F5 com o cursor aberto, leu a página seguinte e confirmou o efeito do `ROLLBACK`.

Para provocar uma falha de leitura no XE, um processo de teste usou o limite de 1 s por chamada. O editor manteve a transação aberta e avançou para a linha 101. O catálogo anterior preservou as 2.000 tabelas e uma nova leitura retornou quatro colunas em 84 ms. O limite padrão continua em 60 s.

O [roteiro de integração](oracle-legado.md#reproduzir-os-testes) inclui uma tabela adicional com chave composta, concedida por outro esquema. Essa variante também exercita as views `ALL_*` para obter os detalhes da tabela compartilhada. Na última execução, a leitura completa levou 6,90 s no XE e 5,55 s no Free. Durante a leitura das colunas, o cancelamento levou 12 ms e 89 ms, respectivamente. O ambiente usado não incluiu o patch 11.2.0.4 nem uma máquina física de baixo desempenho.

## Janela nativa, CPU e memória

O exemplo `performance` abre uma janela GDI de 1280 × 790 com 200 abas sintéticas, sem ler perfis reais. A cada ciclo, exibe a tela inicial durante sete segundos, alterna abas por quatro, abre e fecha o diálogo de atalhos por quatro e simula uma consulta em execução por quatro. O teste solicita uma atualização por segundo mesmo na fase ociosa. A navegação força redesenhos para medir o custo de cada quadro. Na aplicação normal, a entrada, as respostas de tarefas e os prazos de atualização determinam os redesenhos.

O campo `first_ui_ms` mede o tempo desde o início do exemplo até a primeira chamada da lógica da interface. Os campos `p50_cpu_ms` e `p95_cpu_ms` mostram o tempo decorrido por quadro desde a entrada no egui até o fim da atualização da janela. Incluem a rasterização e a cópia pelo GDI quando necessárias. Cada quadro gera uma amostra mesmo quando o egui repete o layout. O exemplo exclui a recuperação de uma área de trabalho real e a latência até a exibição no cliente RDP.

O script `measure-ui.ps1` mede separadamente a CPU do processo, a memória residente e os bytes privados. O campo `cpu_1core` usa um processador lógico como 100%. O campo `gpu3d` registra o contador 3D atribuído ao processo pelo Windows, ou `NA` quando indisponível. A coleta desse contador independe da renderização do DBear.

### Troca contínua de abas com GDI

Em 30/12/2026, três ciclos do exemplo em release no Windows x64, com um Core i3-2100, alternaram 200 abas de uma linha de SQL. O primeiro ciclo rodou sozinho e os dois seguintes compartilharam o mesmo processo.

| Ciclo | Quadros na fase de abas | Mediana por quadro | Percentil 95 |
| --- | ---: | ---: | ---: |
| 1 | 2.485 | 1,183 ms | 2,322 ms |
| 2 | 2.721 | 1,108 ms | 1,980 ms |
| 3 | 3.026 | 1,048 ms | 1,753 ms |

Essa fase pede uma troca por quadro durante quatro segundos e pode ocupar um núcleo inteiro. Os tempos descrevem o trabalho local de desenhar as abas. O teste dispensa o clique do usuário e a transmissão via RDP.

### Histórico de desempenho com WGPU e Glow

As tabelas preservam as últimas execuções das configurações anteriores à adoção exclusiva do GDI. Os tempos de quadro vinham de `frame.info().cpu_usage` do eframe e excluíam a espera de sincronização vertical. A comparação de ThinLTO usou uma revisão intermediária da mesma otimização, antes dos últimos ajustes no fluxo de arquivos e credenciais. A mudança na instrumentação limita a comparação direta com os tempos atuais.

| Configuração | Primeira UI em ms | Abas p50 / p95 em ms | Diálogos p50 / p95 em ms | Quadros em espera |
| --- | ---: | ---: | ---: | ---: |
| Referência WGPU | 358,47 | 0,750 / 1,052 | 0,799 / 1,229 | 41 |
| WGPU otimizado | 440,44 | 0,451 / 0,612 | 0,473 / 0,975 | 41 |
| Glow, efeitos normais | 151,67 | 0,744 / 1,131 | 0,567 / 1,193 | 41 |
| Glow da época, sem efeitos | 261,95 | 0,525 / 0,729 | 0,508 / 1,121 | 9 |
| ThinLTO com WGPU | 565,04 | 0,530 / 0,694 | 0,464 / 0,884 | 41 |

| Configuração | CPU ociosa | CPU em navegação | Maior amostra de GPU 3D | Memória residente ociosa | Pico residente |
| --- | ---: | ---: | ---: | ---: | ---: |
| Referência WGPU | 0% | 19,7–27,3% | 10% | 158,0–158,4 MiB | 183,8 MiB |
| WGPU otimizado | 0–1,51% | 13,6–24,2% | 9% | 197,4–197,5 MiB | 223,5 MiB |
| Glow, efeitos normais | 0% | 19,6–34,3% | 52% | 71,6–72,1 MiB | 79,1 MiB |
| Glow, sem efeitos | 0–1,51% | 12,0–24,0% | 25% | 130,7–131,1 MiB | 137,8 MiB |
| ThinLTO com WGPU | 0–1,49% | 19,6–22,6% | 3% | 198,5–198,8 MiB | 225,0 MiB |

A CPU é o tempo do processo dividido pelo tempo transcorrido e expresso em percentual de um processador lógico. O script amostra o processo a cada 750 ms mais o tempo de consulta ao Windows. A tabela considera a faixa de 2 a 7 segundos para ociosidade e de 9 a 15 segundos para navegação. A GPU é a maior leitura inteira de um mecanismo 3D atribuído ao processo pelo Windows. O pico de memória vem de `PeakWorkingSet64`. As amostras não medem VRAM, energia, atraso físico do clique ou apresentação pelo monitor.

Houve variação entre execuções, inclusive com outros testes e compilações em paralelo. Em outro par WGPU, os picos residentes foram 183,9 e 184,5 MiB. Em um par anterior, ambos chegaram a 224,1 MiB. A referência já tinha baixo consumo ocioso. Os ensaios não mostraram economia consistente de RAM nem inicialização mais rápida com WGPU. Glow abriu com menos memória nas execuções observadas, mas chegou a exigir mais GPU na navegação.

Em cinco ciclos WGPU, cerca de 95 s, as últimas amostras de memória residente em cada ciclo foram 162,8, 162,7, 162,6, 162,1 e 162,9 MiB. O pico foi 184,1 MiB. É um ensaio curto. Falta acompanhar uma jornada completa com conexões, edições, cancelamentos e reaberturas.

Uma repetição final dos testes isolados registrou p50 / p95 de 0,066 / 0,106 ms na rolagem do explorador, 3,448 / 5,596 ms na digitação e 0,130 / 0,166 ms na rolagem da grade. A ordenação numérica levou 21,539 ms na mediana. A maior etapa medida de preparação foi de 2,041 ms. O tempo para concluir a operação inclui a execução fora da interface.

## Compilação e compatibilidade

O aplicativo usa `winit` para a janela do Windows e `egui-winit` para integrar entrada, área de transferência e interface. O desenho 2D do DBear e a apresentação pelo GDI dispensam o eframe e seus renderizadores. O aplicativo carrega fontes e a textura da marca uma vez por contexto.

Os tamanhos a seguir pertencem ao ensaio histórico com dois renderizadores.

| Binário Windows x64 | Bytes |
| --- | ---: |
| Referência em release | 38.277.632 |
| Release com dois renderizadores | 39.532.544 |
| Experimento ThinLTO | 40.734.720 |

Naquele ensaio, o executável com WGPU e Glow pelo eframe 0.38.1 cresceu 1.254.912 bytes em relação à referência. O projeto manteve o perfil release padrão. ThinLTO produziu um binário maior e não mostrou vantagem uniforme em CPU ou memória.

O alvo inspecionado foi `x86_64-pc-windows-msvc` com CRT estático e CPU x86-64 genérica. A inspeção de `rustc`, da configuração Cargo e das opções dos compiladores nativos não encontrou AVX2 obrigatório. O script de build da aplicação rejeita `target-cpu=native` e extensões obrigatórias como AVX, AVX2 e AVX-512 no release desse alvo. As bibliotecas ring e AWS-LC incluem rotinas especializadas escolhidas em execução. O ODPI-C é compilado como C. A inspeção não cobre todo código gerado nem substitui o teste físico com CPU sem AVX2. O cliente OCI x64 e os utilitários externos PostgreSQL também precisam ser compatíveis com a máquina em uso.

## Como repetir

### Validação na máquina de segunda geração

Use a compilação release em uma máquina física com 4 GB e vídeo integrado. Registre modelo da CPU, memória disponível, sistema, driver, renderizador, escala, resolução e taxa do monitor. Repita as ações com a versão anterior e a atual.

1. Com o catálogo e a grade abertos, mova o ponteiro dentro de uma linha e depois atravesse várias linhas lenta e rapidamente. Clique com o botão direito durante o movimento e confira o objeto selecionado. Verifique também a janela parada.
2. Digite no início, no meio e no fim de scripts curtos e de 10 mil linhas. Inclua acentos, repetição de teclas, Enter, apagar, colar, selecionar, arrastar, desfazer e refazer. Teste sugestões com um catálogo grande, inclusive com Ctrl+Espaço.
3. Mantenha várias abas grandes abertas. Alterne entre elas, role com a roda e digite durante mais de um ciclo de recuperação. Verifique a restauração ao reabrir. Repita durante a leitura do catálogo e a chegada de resultados. Teste também o catálogo bloqueado.
4. Observe o tempo até a letra aparecer, as pausas mais longas, a CPU do processo, o uso de memória e a paginação. Confira que o texto e os comandos chegam uma só vez, na ordem esperada. Registre separadamente a falta de aceleração gráfica.

### Reprodução dos ensaios

Use uma cópia da mesma base e a mesma resolução, escala, taxa de atualização e política de energia. Separe medições com cache frio e aquecido. Para comparar versões, mantenha duas árvores Git com diretórios de build separados. Use o mesmo roteiro nas duas versões e alterne a ordem das execuções. Ao comparar com uma revisão anterior à existência dos benchmarks, adapte apenas os cenários de medição ao contrato daquela revisão.

Execute os testes de janela em uma sessão interativa do Windows x64. Cada teste abre seu próprio processo. O primeiro confirma a captura da área de trabalho e o segundo verifica o encerramento após uma notificação com a janela minimizada.

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test --locked --release -p dbear --bin DBear gdi_window_captures_one_workspace -- --ignored --nocapture
cargo test --locked --release -p dbear --bin DBear software_window_handles_worker_wakeup_and_close_while_minimized -- --ignored --nocapture
cargo test --locked -p explorer --release --test navigation -- --ignored --nocapture
cargo test --locked -p sql-editor --release --test performance -- --ignored --nocapture
cargo test --locked -p sql-editor --release --lib large_catalog -- --ignored --nocapture
cargo test --locked -p data-grid --release grid_workload -- --ignored --nocapture
cargo build --locked --release --bin DBear --example performance
.\scripts\measure-ui.ps1
.\scripts\measure-ui.ps1 -Repeat 5
```

Para o ensaio mais longo, use `-Repeat 190` para cerca de uma hora ou `-Repeat 500` para cerca de 2 h 38 min. Para comparar ThinLTO, em uma sessão PowerShell separada, execute os comandos abaixo.

```powershell
$env:CARGO_PROFILE_RELEASE_LTO = 'thin'
cargo build --locked --release --target-dir target/lto --bin DBear --example performance
.\scripts\measure-ui.ps1 -Executable .\target\lto\release\examples\performance.exe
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

### Cobertura histórica das integrações

A suíte padrão passou com 292 testes. Os 64 casos opcionais foram executados por grupo, com bancos e ferramentas adequados, em diferentes etapas da implementação. Os logs de aprovação foram conferidos pelo nome de cada teste. A checagem de formatação, o Clippy em todos os alvos com avisos tratados como erros e a compilação release passaram.

- PostgreSQL 18 em Docker, com catálogo, cursores, edição, conflitos, transações, chaves, controles de sessão, cancelamento, backup e restauração, CSV e designers. O exemplo nativo validou consulta, cancelamento de `pg_sleep`, execução seguinte e autocomplete.
- Oracle Free 23 com o driver nativo e XE 11gR2 com OCI. Foram exercitados fragmentos de catálogo, permissões, consultas, edição, transações, cancelamento, monitor, inspetores, diagrama e Data Pump. O roteiro gráfico passou nos dois tamanhos de janela. Também passaram TCPS com validação da CA e nome de servidor e o uso simultâneo de PostgreSQL e Oracle.
- Cofre de credenciais do Windows, falha e recuperação de referência salva, troca e reversão, gravação de preferências e recuperação da área de trabalho. Os testes de download e reutilização dos utilitários, consulta ao feed público e `scripts/test-windows-update.ps1` passaram com arquivos de teste.
- Testes de interação egui cobrem foco e geometria de abas, pesquisa e expansão fora da tela, mudança de DPI, seleção, desfazer/refazer, paginação, filtro e ordenação concorrentes. Os benchmarks de tempo ficam separados dos testes funcionais para evitar que máquinas de CI distintas determinem um limite absoluto.

### Critério para as próximas versões

Registre p50, p95, picos, CPU, memória e tempo até o primeiro quadro no console e no TS. Investigue regressões repetíveis no mesmo equipamento. Mantenha o teste funcional que executa SQL com a leitura de metadados bloqueada e as verificações de paginação, seleção, transações e integridade. Ao homologar no i3-2100 ou equivalente, meça apresentação de quadros e latência de entrada. Verifique a meta de 60 FPS quando houver interação e de baixo uso de CPU em repouso. Não use somente a duração do passe em CPU para aprovar essas metas.

### Limitações e próximos passos

1. O editor mantém o texto integral para o contrato de edição do egui. Linhas individuais extremas, seleção total, histórico e acessibilidade podem aumentar o custo. Avaliar um buffer por trechos se perfis reais confirmarem o gargalo.
2. Uma célula excepcionalmente grande pode ultrapassar a duração prevista de uma etapa de filtro. A intercalação e a construção inicial de índices ainda merecem medição em máquinas com pouca memória. Uma ordenação já iniciada pode terminar após o fechamento da aba e sua resposta será descartada.
3. A abertura inicial das configurações e da área de trabalho antecede a janela. O carregamento de fontes do sistema ocorre na criação da interface. Os seletores nativos de arquivos continuam modais. O encerramento forçado pode precisar aguardar o gravador de recuperação. Ainda há trabalho síncrono nesses pontos.
4. Medir separadamente disco rígido, rede com latência, catálogos reais de dezenas de milhares de objetos, sessões com limites baixos e várias horas de trabalho. Avaliar dividir consultas de catálogo completo e refinar invalidação após DDL. A medição local não quantificou a contenção de cada mutex.
5. Os ensaios sintéticos no i3-2100 cobrem parte da navegação. A homologação completa ainda exige medir a resposta ao gesto físico e a exibição no monitor, tanto em sessão local quanto no cliente TS.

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
