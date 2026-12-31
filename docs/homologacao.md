# Homologação do DBear

## Desempenho em cada versão

Execute o [roteiro de desempenho](desempenho.md#como-repetir) em release em um computador de segunda geração com 4 GB e vídeo integrado. Compare com a versão anterior nesse mesmo equipamento, inclusive com o catálogo bloqueado. Use a máquina de desenvolvimento para verificar o comportamento da interface. Reserve as conclusões sobre fluidez para os resultados no equipamento alvo.

## O que verificar antes da versão estável

Use uma cópia dos dados e perfis de teste. Guarde o número da versão, o SHA-256 do pacote, o sistema operacional, a versão do servidor e o driver usado. Anote o resultado de cada etapa sem copiar comandos com dados privados para chamados ou relatórios.

| Cenário | Resultado esperado |
|---|---|
| Marcar **Produção** e abrir uma consulta em 800 × 550 | O perfil aparece destacado mesmo com o Explorador oculto. A confirmação mostra destino e trecho de SQL |
| Usar **Ctrl + Enter** em um UPDATE com uma linha vazia antes do WHERE | Apenas a linha filtrada muda. Selecionar a parte sem o filtro pede confirmação |
| Iniciar uma exclusão e, em outra sessão, renomear a tabela ou coluna e criar uma substituta | O designer recusa a alteração e preserva ambos os objetos. Repetir com renomeação e limpeza da tabela |
| Editar o script de uma view, função ou procedure no PostgreSQL e aplicar enquanto outra sessão altera a mesma definição | O DBear recusa o rascunho desatualizado, conserva seu texto na aba e mantém a alteração confirmada pela outra sessão. Em modo manual, a transação anterior permanece aberta |
| Abrir uma transação em uma aba SQL, consultar em outra aba do mesmo perfil e fechar a primeira aba | O estado da transação fica visível e a transação continua aberta após o fechamento da aba. Na saída do DBear, voltar preserva a transação. Confirmar e reverter têm o efeito esperado, verificado de outra sessão |
| Fazer uma função PostgreSQL escrever por linha de uma consulta paginada automática | A função não deixa uma gravação parcial em tabelas permanentes. Validar separadamente a execução integral de um script revisado |
| Restaurar uma aba de definição PostgreSQL e executar `SELECT generate_series(1, 150)` | A rolagem alcança 150 linhas. Um SELECT curto não dispara a atualização completa do catálogo. Um DDL seguinte ainda atualiza a árvore |
| Executar uma projeção simples com chave em uma conexão de maior latência | Se a prévia aparecer, apenas a leitura está disponível durante a verificação das colunas. Cancelar e consultar em outra aba não mistura as respostas. Confira os tempos no cabeçalho |
| No Oracle nativo, marcar **LOBs sob demanda** e consultar uma tabela com duas páginas, textos Unicode, valores vazios e nulos | Os valores pendentes ficam identificados. **Carregar LOBs** substitui cada indicação na linha correta. A exportação só fica disponível após o carregamento. Repita com outra consulta na sessão para conferir a indicação de expiração |
| Bloquear a segunda linha de um lote em outra conexão e solicitar cancelamento | Nenhuma alteração do lote persiste. Uma transação anterior do usuário continua aberta. Se o servidor não confirmar o resultado, a grade impede o reenvio |
| Salvar rascunhos diferentes em duas instâncias e interromper uma delas após o salvamento | Os dois textos reaparecem na próxima abertura da instância principal. Nenhum SQL é repetido |
| Digitar um rascunho de consulta sem salvar. Usar **Fechar aba** e repetir com **Fechar todas** em abas de consulta não fixadas | As abas fecham diretamente e seus rascunhos ficam fora da restauração |
| Editar uma linha da grade, um formulário do designer e uma definição vinculada ao objeto. Usar **Fechar aba** e **Fechar todas**. Repetir com uma consulta em execução | Cancelar a confirmação mantém as edições abertas. Confirmar **Fechar todas** fecha as abas não fixadas. Uma consulta em execução bloqueia o fechamento da aba que a iniciou |
| Ordenar valores negativos, nulos, 2,00 e 10,00 em uma coluna decimal | A ordem numérica das linhas carregadas corresponde à consulta ordenada pelo banco, observada a posição de nulos |
| Iniciar uma exportação grande, cancelar e depois concluir outra | O arquivo anterior sobrevive ao cancelamento. No arquivo completo, confira contagem, cabeçalho, caracteres especiais, campos vazios e nulos |
| Executar DDL manual no Oracle após uma alteração pendente | O aviso explica o efeito sobre as outras abas antes do envio. Cancele e resolva a transação antes de prosseguir |

## Volume e desempenho

Veja [o ensaio comparativo do editor SQL](diagnostico-execucao-sql.md). Ao comparar versões, guarde separadamente a primeira execução e as repetições aquecidas. Separe o tempo de leitura das linhas, a disponibilidade da edição e a liberação da sessão. Para medir o custo dos LOBs, compare o mesmo SQL com a opção ligada e desligada e registre também o tempo necessário para obter o conteúdo completo.

Como referência para repetir a validação local, o teste `postgres_editor_csv_and_bounded_grid` usa 100.000 registros sintéticos com uma coluna de 512 bytes, um identificador e um decimal. No Windows x64 com PostgreSQL 18.7, a grade do editor reteve 54.068 linhas com o limite de 32 MiB usado naquele ensaio. A exportação integral por cursor e pela aba **Dados** gerou 100.000 linhas de dados e um cabeçalho. A grade da tabela manteve 200 linhas. Os limites e escopos estão descritos em [Grades e exportação CSV](grades.md).

Repita com largura de linha, tamanho de catálogo, latência de rede e número de consultas simultâneas representativos do uso real. Defina com os usuários o tempo aceitável para a primeira página, o cancelamento e a exportação. Meça o pico de memória do processo e observe a resposta da interface enquanto outras abas estão ocupadas. A contagem das linhas da grade cobre apenas parte desse consumo.

## Atualização e reversão no Windows

1. No Windows com Node.js e o ambiente de compilação do DBear, execute `.\scripts\test-windows-update.ps1` sem credenciais de produção. O teste cria um par temporário de chaves Ed25519, assina duas versões de teste e exercita a instalação e a reversão.
2. Para testar uma versão candidata, envie uma tag com sufixo, como `v0.2.0-rc.1`. Confira o commit e os testes do Windows, PostgreSQL e Oracle antes de aprovar o ambiente `windows-signing`. Confirme que a publicação aparece como pré-release e que o atualizador de uma instalação estável a ignora.
3. Verifique o SHA-256 do ZIP e a assinatura do `DBear.exe` extraído conforme o [guia de distribuição](distribuicao-windows.md#primeira-instalação-assinada). Confira a chave pública por um canal de confiança independente do download. Teste em uma pasta separada.
4. Use uma instalação de teste que já recebeu uma atualização estável. Confira se `DBear.exe.bak` contém uma versão anterior assinada com a mesma chave. Feche o DBear, execute `.\DBear.exe --rollback` e confirme. Ao reabrir, confira a versão restaurada e a pausa das atualizações. [Reative as atualizações](distribuicao-windows.md#reversão) somente quando a versão disponível estiver liberada para uso.
5. Antes de reverter, deixe rascunhos de uma consulta e de uma definição PostgreSQL, abra uma Central DBA vinculada a um perfil salvo e registre uma pendência de teste. Volte à versão estável anterior, confira o texto e o perfil dos rascunhos e altere o tema. Na v0.1.15, a Central DBA aparece como uma aba SQL vazia e pode ser fechada. Reabra o candidato e confira a recuperação dos rascunhos e da pendência.

## Critério de liberação

Comece com uma conta de leitura e um grupo pequeno. Libere escrita somente após validar as permissões do perfil, os cenários de concorrência, o backup e a restauração em uma base separada. Em caso de gravação incerta, interrompa novas tentativas e confira a operação diretamente no banco. Registre qual sessão, horário e tabela precisam de conferência.

Valide cada conjunto de servidor, driver e transporte usado pela equipe. A homologação com Oracle Free e o driver nativo não cobre o [cliente OCI legado](oracle-legado.md).

Registre os resultados e a decisão do responsável antes da distribuição. Para publicar a versão estável, envie uma nova tag sem sufixo no formato `vX.Y.Z` ou `X.Y.Z`. Após os testes, confira o commit e aprove uma vez o ambiente `windows-signing`. A [publicação automática](distribuicao-windows.md#testes-e-publicação) já disponibiliza a versão aos clientes elegíveis. Confira o ZIP e seu SHA-256 na publicação estável.
