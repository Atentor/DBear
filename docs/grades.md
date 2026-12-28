# Grades e exportação CSV

## Consultas grandes

No editor SQL, uma consulta compatível busca até 100 linhas por lote. Na aba **Dados**, a primeira página traz até 200 linhas. A rolagem pede mais linhas conforme necessário. **Exibir todos** pede confirmação e continua em lotes de até 1.000 linhas. A leitura para quando a consulta termina, atinge um limite ou você cancela.

Na aba **Dados**, **Exibir todos** inicia a leitura desde o começo do objeto. No editor, o DBear continua o cursor atual. Use **Ctrl + .** para interromper a leitura. Confira o contador e o aviso de resultado parcial antes de interpretar a grade como o resultado completo.

### Limites

Os padrões contabilizam 32 MiB por resultado de uma execução e 256 MiB somando as grades de resultados e dados da instância. A conta inclui o espaço reservado pelas células e as estruturas das linhas recebidas. Ela não mede a memória total do processo. O driver, os lotes em trânsito, as edições locais e a interface ocupam espaço adicional. Fechar a aba ou substituir o resultado libera sua reserva.

Para ajustar os limites, defina os valores em MiB inteiros positivos antes de iniciar o DBear. Este exemplo usa PowerShell e vale para os processos iniciados nessa sessão.

```powershell
$env:DBEAR_QUERY_LIMIT_MIB = '48'
$env:DBEAR_RESULTS_LIMIT_MIB = '192'
.\DBear.exe
```

Valores inválidos ou iguais a zero usam o padrão. O limite global também restringe uma consulta individual. Continuam valendo os limites próprios de cada provedor, incluindo os de scripts sem paginação e o limite de 64 MiB do cursor Oracle. Se uma linha ultrapassar o espaço restante, a grade conserva apenas as linhas completas já aceitas. Para consultas com campos muito grandes, selecione somente as colunas necessárias.

## Ordenar

O botão no cabeçalho ordena apenas as linhas carregadas. Um clique ordena em ordem crescente, o segundo em ordem decrescente e o terceiro restaura a ordem recebida. O DBear usa o tipo informado pelo provedor para distinguir texto de números. Decimais, inteiros e notação científica são comparados sem conversão para ponto flutuante. Quando falta o tipo, a comparação numérica depende de todos os valores preenchidos da coluna serem números reconhecidos. Use `ORDER BY` para ordenar no banco antes da paginação.

## Escolher o conteúdo do CSV

Use o botão de download da grade ou **Exportar seleção em CSV** no menu de contexto.

| Opção | Conteúdo |
| --- | --- |
| Linhas carregadas | Aplica a ordem e o filtro locais às linhas já recebidas. Inclui valores em edição que já estão na grade. |
| Seleção | Exporta apenas as linhas e colunas selecionadas. As lacunas da seleção ficam vazias. |
| Toda a consulta | Exporta as linhas carregadas na ordem original e consome o restante do cursor. O texto SQL do editor não é executado novamente. A grade mantém as linhas que já estavam em memória. |
| Toda a tabela ou visão | Executa um novo `SELECT` do objeto na sessão atual, desde o início. Pode encerrar outro cursor dessa sessão e refletir mudanças mais recentes no banco. |

As duas opções de leitura completa ignoram a ordenação e o filtro locais. Elas exigem sessão disponível e nenhuma edição pendente. A consulta inteira só aparece com um cursor válido e resultado ainda não truncado. Inicie a exportação antes de atingir o limite da grade. O SQL continua sujeito a `WHERE`, `ORDER BY` e `LIMIT`. Revise consultas com efeitos colaterais em transações manuais antes de consumir os lotes restantes.

A gravação ocorre em segundo plano com contador de linhas e botão **Cancelar**. A leitura completa usa um lote por vez. Uma falha de leitura, uma resposta parcial do provedor ou o cancelamento interrompe a operação e preserva o arquivo anterior. Durante uma transação manual, o cancelamento aguarda o lote em andamento para evitar abortar a transação no servidor. Reserve espaço na pasta de destino para o arquivo temporário e o arquivo anterior.

O arquivo usa UTF-8, cabeçalho, vírgula como separador e quebras de linha CRLF. Valores `NULL` ficam sem conteúdo e textos vazios aparecem como `""`. Ao abrir arquivos com dados de terceiros em uma planilha, importe os campos como texto se quiser preservar a representação original.
