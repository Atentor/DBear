# Grades e exportação CSV

## Consultas grandes

No editor SQL, uma consulta compatível busca até 100 linhas por lote. Na aba **Dados**, a primeira página traz até 200 linhas. A rolagem pede mais linhas conforme necessário. **Exibir todos** pede confirmação e continua em lotes de até 1.000 linhas. A leitura para quando a consulta termina, atinge um limite ou você cancela.

Na aba **Dados**, **Exibir todos** inicia a leitura desde o começo do objeto. No editor, o DBear continua o cursor atual. Use **Ctrl + .** para interromper a leitura. Confira o contador e o aviso de resultado parcial antes de interpretar a grade como o resultado completo.

### Quando a primeira página aparece

Em uma consulta de leitura compatível no PostgreSQL ou Oracle, você pode ver as primeiras linhas enquanto o DBear mostra **Verificando colunas…**. Nessa etapa, a grade permite leitura. A edição depende da confirmação da tabela, das colunas e da chave. O DBear mantém o cursor, a transação e o esquema da própria sessão. Cancelar, fechar ou executar outro comando descarta a prévia daquela execução.

O rodapé mostra **IDE** para a duração até a primeira página chegar à IDE. Passe o ponteiro sobre o valor para ver a espera por conexão, a chegada do lote ao driver, o primeiro desenho da grade em CPU, a conclusão dos metadados e a liberação da sessão após a verificação da transação. O primeiro desenho depende de a aba estar visível. O histórico registra a conclusão do comando. Resultados sem linhas, páginas com mais de 100 linhas ou acima de 1 MiB de dados para a prévia aguardam a resposta definitiva.

### LOBs sob demanda no Oracle nativo

Por padrão, o DBear lê os valores completos. Antes de executar uma consulta individual no editor, marque **LOBs sob demanda** na barra de resultados da aba. Em painéis estreitos, o rótulo é **LOBs**. Se a primeira página incluir CLOB, NCLOB ou BLOB não vazio, a grade indica o tipo e o tamanho dos valores pendentes. Um valor nulo permanece nulo. O tamanho dos textos usa unidades UTF-16 e o dos binários usa bytes.

Use **Carregar LOBs** para buscar o conteúdo das linhas já recebidas. O DBear usa os localizadores da sessão original sem executar o SQL outra vez. A edição, a exportação e **Exibir todos** aguardam a leitura integral. As próximas páginas passam a trazer os valores completos. Se nenhum LOB precisar de leitura na primeira página, as demais também chegam completas.

Cada sessão mantém até 4.096 localizadores. Ao atingir o limite, os próximos valores são lidos integralmente. Outra execução na sessão, a desconexão ou dois minutos de inatividade podem encerrar a leitura. Se a prévia expirar ou ocorrer uma falha, confira a mensagem exibida no painel de resultados e execute novamente a consulta quando for seguro. Para restringir o volume, selecione menos linhas ou use uma projeção explícita como `DBMS_LOB.SUBSTR(observacao, 250, 1)` para obter apenas um trecho do texto.

### Limites

Os padrões contabilizam 64 MiB por resultado de uma execução e 512 MiB somando as grades de resultados e dados da instância. A conta inclui o espaço reservado pelas células e as estruturas das linhas recebidas. Ela não mede a memória total do processo. O driver, os lotes em trânsito, as edições locais e a interface ocupam espaço adicional. Fechar a aba ou substituir o resultado libera sua reserva.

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
