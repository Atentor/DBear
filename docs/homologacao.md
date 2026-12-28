# Homologação do DBear

## Desempenho em cada versão

Execute o [roteiro de desempenho](desempenho.md#como-repetir) em release. Registre as medições na mesma máquina e compare com a versão anterior. Inclua o teste com o catálogo bloqueado e a verificação em hardware legado antes de comunicar compatibilidade ou metas de fluidez.

## O que verificar antes do piloto

Use uma cópia dos dados e perfis de teste. Guarde o número da versão, o SHA-256 do pacote, o sistema operacional, a versão do servidor e o driver usado. Anote o resultado de cada etapa sem copiar comandos com dados privados para chamados ou relatórios.

| Cenário | Resultado esperado |
|---|---|
| Marcar **Produção** e abrir uma consulta em 800 × 550 | O perfil aparece destacado mesmo com o Explorador oculto. A confirmação mostra destino e trecho de SQL |
| Usar **Ctrl + Enter** em um UPDATE com uma linha vazia antes do WHERE | Apenas a linha filtrada muda. Selecionar a parte sem o filtro pede confirmação |
| Iniciar uma exclusão e, em outra sessão, renomear a tabela ou coluna e criar uma substituta | O designer recusa a alteração e preserva ambos os objetos. Repetir com renomeação e limpeza da tabela |
| Abrir uma transação em um perfil e consultar em outra aba do mesmo perfil | O estado fica visível. Na saída, voltar preserva a transação. Confirmar e reverter têm o efeito esperado, verificado de outra sessão |
| Fazer uma função PostgreSQL escrever por linha de uma consulta paginada automática | A função não deixa uma gravação parcial em tabelas permanentes. Validar separadamente a execução integral de um script revisado |
| Bloquear a segunda linha de um lote em outra conexão e solicitar cancelamento | Nenhuma alteração do lote persiste. Uma transação anterior do usuário continua aberta. Se o servidor não confirmar o resultado, a grade impede o reenvio |
| Salvar rascunhos diferentes em duas instâncias e interromper uma delas após o salvamento | Os dois textos reaparecem na próxima abertura da instância principal. Nenhum SQL é repetido |
| Ordenar valores negativos, nulos, 2,00 e 10,00 em uma coluna decimal | A ordem numérica das linhas carregadas corresponde à consulta ordenada pelo banco, observada a posição de nulos |
| Iniciar uma exportação grande, cancelar e depois concluir outra | O arquivo anterior sobrevive ao cancelamento. No arquivo completo, confira contagem, cabeçalho, caracteres especiais, campos vazios e nulos |
| Executar DDL manual no Oracle após uma alteração pendente | O aviso explica o efeito sobre as outras abas antes do envio. Cancele e resolva a transação antes de prosseguir |

## Volume e desempenho

Como referência para repetir a validação local, o teste `postgres_editor_csv_and_bounded_grid` usa 100.000 registros sintéticos com uma coluna de 512 bytes, um identificador e um decimal. No Windows x64 com PostgreSQL 18.7, a grade do editor reteve 54.068 linhas com o limite padrão de 32 MiB. A exportação integral por cursor e pela aba **Dados** gerou 100.000 linhas de dados e um cabeçalho. A grade da tabela manteve 200 linhas. Os limites e escopos estão descritos em [Grades e exportação CSV](grades.md).

Repita com largura de linha, tamanho de catálogo, latência de rede e número de consultas simultâneas representativos do uso real. Defina com os usuários o tempo aceitável para a primeira página, o cancelamento e a exportação. Meça o pico de memória do processo e observe a resposta da interface enquanto outras abas estão ocupadas. A contagem das linhas da grade cobre apenas parte desse consumo.

## Critério de liberação

Comece com uma conta de leitura e um grupo pequeno. Libere escrita somente após validar as permissões do perfil, os cenários de concorrência, o backup e a restauração em uma base separada. Em caso de gravação incerta, interrompa novas tentativas e confira a operação diretamente no banco. Registre qual sessão, horário e tabela precisam de conferência.

Valide cada conjunto de servidor, driver e transporte usado pela equipe. A homologação com Oracle Free e o driver nativo não cobre o [cliente OCI legado](oracle-legado.md). Antes da promoção, confirme a assinatura do pacote, ensaie a reversão e registre a decisão do responsável pelo piloto conforme o [guia de distribuição](distribuicao-windows.md).
