# DBear para desenvolvedores SQL e DBAs

**Análise de 30/12/2026 · Código avaliado em `38a666a` · PostgreSQL e Oracle**

Para os provedores adicionados depois desta análise, consulte os guias de [MySQL](mysql.md#administração-e-diagnóstico) e [SQL Server](sql-server.md#administração-e-diagnóstico).

A implementação adiciona a **Central DBA**, a comparação de resultados e ambientes, ferramentas para transações independentes e controles para mudanças em produção. O quadro a seguir descreve cada uma das 30 frentes e seus limites. Os critérios de aceite originais estão preservados como referência para a homologação.

[Onde começar](#onde-começar) · [Navegação e manutenção](#navegação-e-manutenção) · [30 frentes](#cobertura-por-item) · [Ensaios](#validação-desta-entrega) · [Riscos da linha de base](#p0--corrigir-os-riscos-de-operação) · [Critérios originais](#ordem-de-entrega)

## Entrega local e limites

Esta seção acompanha a implementação sobre a revisão `38a666a`. A análise a partir de **Como interpretar a análise** descreve a linha de base anterior. O quadro distingue o que se pode usar na IDE do que ainda exige trabalho ou ensaio. A presença de uma função no menu não certifica a operação em produção.

### Onde começar

- **Plantão** · Selecione o perfil e abra **Consulta → Central DBA**. Em **Saúde e atividade**, atualize duas vezes para ver taxas. Compare **Top SQL**, **Esperas**, **Transações abertas** e **Sessões**. Use **Ver SQL** para conferir a fonte. O intervalo automático vale para a aba ativa. **Inventário de conexões** mostra os últimos indicadores de cada perfil sem abrir todos os servidores.
- **Mudança** · Selecione uma linha em **Parâmetros**, **Usuários e papéis**, **Permissões por objeto**, **Tabelas e estatísticas** ou **Índices**. Abra **Manutenção**, escolha a operação e use **Abrir SQL** para gerar uma aba vinculada. Revise o escopo, as transações e o plano de retorno. Execute conscientemente e confira a nova coleta. A sessão auxiliar não herda os comandos `SET` da sessão do editor. Abra a consulta de identidade no editor para conferir o papel e o escopo efetivos.
- **Comparação** · Colete **Objetos → Colunas** na origem. Em **Consulta → Comparar resultados e ambientes**, escolha **Usar como origem**. Abra o mesmo relatório no destino, volte ao comparador e escolha **Comparar**. A chave inicial é tabela e coluna. Para consultas livres, marque a chave completa. Quando a origem e o destino usam nomes diferentes de schema, projete somente as colunas que deseja comparar. A captura inclui as linhas ocultas pelo filtro local. **Salvar origem…** cria um arquivo `.dbearcmp` protegido para o usuário atual do Windows. **Abrir origem…** e **Abrir destino…** permitem comparar coletas arquivadas sem iniciar conexão. Um destino aberto de arquivo não habilita migrações. Para gerar SQL, abra o relatório do destino conectado e selecione as diferenças. Quando existir uma coluna compatível somente no destino, indique explicitamente se deseja renomeá-la. Revise dependências e privilégios antes de executar.
- **Dados** · Na aba **Dados**, clique em **Servidor · filtro e análise** na barra superior. Em janelas estreitas, o botão aparece como um ícone de filtro. Em **Filtro**, escolha coluna, operador e valor, clique em **Adicionar**, monte a ordenação e selecione **Aplicar no servidor**. A consulta gerada em **Análise** usa o filtro aplicado. **Exibir todos** usa uma consulta única sujeita aos limites da grade. Para transportar mais dados, consulte [Grades](grades.md). Use **Consulta → Nova aba em sessão própria** para isolar outra transação.
- **Operações pendentes** · Em **Consulta → Inventário de conexões**, abra o registro local. Filtre **Só pendências**, use **Conferir…**, confirme o destino e verifique os dados ou o log do servidor antes de resolver uma dúvida sobre commit. É possível reabrir uma conferência. A IDE não repete a operação.
- **Bastion** · Em **Inventário de conexões → Túneis SSH**, informe host, usuário e porta do bastion, porta local e endereço do banco visto pelo bastion. Use o cliente OpenSSH do sistema com a chave do servidor já conhecida e uma identidade local ou no agente. **Abrir túnel** cria um encaminhamento de loopback. Conecte o perfil à porta local e confira o destino. O processo ativo não comprova a identidade do banco. A verificação TLS usa o nome do perfil. Mantenha a validação do certificado. Feche as transações antes de encerrar o túnel ou a IDE.
- **Agendas** · Em **Agendamentos** e **Histórico de jobs**, consulte os dois relatórios na mesma Central DBA. O calendário reúne os resultados. Filtre por dia, tarefa e falhas. A próxima execução do Oracle vem do Scheduler. A estimativa local do pg_cron considera expressões compatíveis de cinco campos, até 366 dias. Horário de verão, sobreposição, intervalos em segundos e agendas especiais exigem conferência no servidor.
- **Código** · Em **Consulta**, use a busca, a sugestão de JOIN, a formatação com prévia, o plano da seleção e a execução por etapas. Consulte também [Depuração](depuracao.md) e [Isolamento](isolamento-workspace.md).

![Central DBA no PostgreSQL 18.7 com banco de teste local](central-dba.png)

### Navegação e manutenção

A Central mantém os relatórios na aba da conexão. Na lateral, pesquise por nome ou tarefa, como `vacuum`, `grant` ou `backup`. A busca ignora acentos. **Enter** abre o primeiro resultado. Em uma janela estreita, o primeiro ícone à esquerda do título abre a lista.

#### Investigar uma tabela

1. Em **Objetos → Tabelas e estatísticas**, use **Ctrl+F** na grade e procure `pedidos`. Para restringir a busca, selecione **Tabela**, escolha **Igual (Aa)** e digite o nome com a capitalização do banco. **Igual** ignora a diferença entre maiúsculas e minúsculas. Os operadores incluem também **Contém**, **Começa com**, **Diferente**, limites numéricos, **NULL** e **Não NULL**.
2. Selecione a linha e abra **Relacionados → Índices**. Na janela estreita, use **Vínculos**. Confira o filtro e o contador de linhas visíveis sobre o total carregado. A ordenação usa o cabeçalho. O menu da célula também permite **Filtrar por este valor**.
3. Use duplo clique ou **Enter** no nome do índice para inspecioná-lo. Na mesma linha, o nome da tabela abre a tabela. O botão **Abrir objeto** usa o objeto principal da linha. A seta ao lado oferece, conforme o objeto, **Dados**, **Colunas**, **DDL**, **Diagrama**, **Impacto** ou a referência local. O DBear verifica o catálogo da sessão de origem mesmo se o Explorador estiver fechado.
4. Volte à aba **Central DBA**. As setas **Voltar** e **Avançar** refazem a coleta e recuperam a ordenação e o filtro. A seleção é recuperada quando a linha possui uma identidade única reconhecida. Os atalhos permanecem no schema da conexão. Uma reconexão descarta o histórico e os lotes locais.
5. Em **Detalhes**, leia os campos da linha sem rolar a grade na horizontal. Passe o mouse sobre o título do campo para conferir seu nome técnico. Em **Top SQL**, use **Ver consulta** para ler o texto capturado e **Ver SQL** para abrir a consulta que produziu o relatório.

![Índices da tabela pedidos filtrados pelo atalho Relacionados](central-indices.png)

O filtro atua nas linhas já carregadas. **Recorte** indica que a coleta pode estar incompleta. **Exportar** usa a ordem e o filtro visíveis. O menu da grade exporta somente a seleção. Os formatos são CSV, TSV e JSONL. Já o comparador usa a coleta inteira. As máscaras aplicadas para cópia e exportação continuam ativas ao navegar. Se um filtro contiver um valor mascarado, o histórico pede para refazer ou limpar o filtro. Remova as máscaras em **Exportar** para reativar os atalhos de objeto e manutenção.

#### Preparar uma mudança

Em **Tabelas e estatísticas**, selecione a tabela e abra **Manutenção → Atualizar estatísticas → Abrir SQL**. Confira a conexão, o schema e a instrução na nova aba. Abrir o editor não envia a alteração ao banco. As opções dependem do motor, do objeto e do perfil. Em um perfil de consulta, o painel oferece somente leituras.

No Oracle, o bloco gerado para atualizar estatísticas de tabelas, índices ou partições exige uma sessão sem gravações pendentes. Se outras abas compartilham essa sessão com uma transação aberta, finalize a transação ou prepare a manutenção em uma sessão própria.

![Painel de manutenção de public.pedidos em uma conexão PostgreSQL de teste](central-manutencao.png)

Em **Usuários e papéis**, **Associações** ou **Permissões por objeto**, use **Adicionar** em cada linha. **Revisar lote** inclui as instruções adicionadas naquele relatório, inclusive as de linhas que o filtro ocultou. Se uma nova coleta invalidar uma delas, confira e remova as desatualizadas antes da revisão.

#### Investigar atividade

Em **Saúde e atividade**, **Bloqueadas** abre o monitor de sessões e **Ociosas em TX** abre as transações. Ao selecionar uma linha com identificador de sessão compatível, **Localizar sessão** procura o identificador no monitor atualizado. Confira a identidade da sessão antes de agir, pois o servidor pode reutilizar identificadores.

No PostgreSQL, quando alguma sessão do banco tem estado indisponível para a coleta, **Ativas**, **Ociosas em TX** e **Bloqueadas** aparecem como indisponíveis. Nesse caso, o inventário indica cobertura parcial da atividade e o alerta de bloqueios aguarda uma contagem completa.

### Cobertura por item

| Item | Disponível nesta implementação | Limite ou etapa pendente |
|---|---|---|
| 01 | Modal em toda execução, retenção por campo, dados sensíveis, limpeza, migração protegida no Windows, binds nos comandos compatíveis. | Casos incompatíveis continuam com substituição literal sinalizada. A política de log do servidor é independente. |
| 02 | Escopo e conteúdo separados, inventário do arquivo, revisão de conflitos e verificação no destino. Data Pump com seleção e remapeamento. | Inventário e amostras não demonstram equivalência integral de dados, permissões e dependências. |
| 03 | O cadeado do Explorador ativa **Somente leitura na IDE** no perfil e restringe o editor SQL e as ferramentas de gravação. Revisão de produção, validação da sessão e avisos após rollback ou perda da conexão. | Os privilégios da conta são administrados no servidor. Pendências observadas e salvas ficam protegidas no Windows. Uma queda antes do evento ou da gravação local pode perder o registro. |
| 04 | PostgreSQL recusa COPY interativo antes de enviar o script e preserva a transação. | A carga pela grade é um fluxo separado. |
| 05 | Identidade da sessão, validação de papel efetivo no PostgreSQL, compatibilidade OCI, restrições e diagnóstico de recursos por motor. | Falta uma matriz exaustiva por privilégio, extensão, versão e contêiner. |
| 06 | Roteiro de bancos descartáveis, backup PostgreSQL, Data Pump delegado, Central DBA e testes de integração. | Cada transporte, versão e perfil de permissão requer sua própria execução. |
| 07 | Cadeia de bloqueadores, esperas, duração, contexto, ações com alvo verificado e detalhes de sessão. | RAC e cadeias que atravessam instâncias precisam de ambiente específico. |
| 08 | Saúde, contadores, série em memória, Top SQL por diferença de coletas e acompanhamento de transações. | As listas podem estar limitadas. A coleta local termina com a aba. CPU e disco do host exigem fonte externa. |
| 09 | Plano visual, filtros e comparação. Medição explícita no PostgreSQL. Oracle estima a seleção e lê o plano de cursor disponível. | Seleção única sem binds. O banco pode não fornecer métricas observadas. |
| 10 | Parâmetros, persistência, SQL por escopo, indicação de ativação, RESET no PostgreSQL e conferência de mudanças antes do envio de SQL gerado. | Uma nova conexão não reproduz configurações locais do editor. Confirmar a efetivação após aplicar, recarregar ou reiniciar. |
| 11 | Papéis, caminhos de herança, privilégios, políticas, revisão e lote de concessões e revogações. | Conferir a conta efetiva e as políticas com login de teste. Não há simulação integral de privilégios. |
| 12 | Tamanhos, variação entre amostras de tabelas no PostgreSQL, arquivos, índices, partições, estatísticas, geração de manutenção e progresso. | Não há série persistente de crescimento ou previsão completa de bloqueios. |
| 13 | Indicadores de replicação e retenção em leitura, conforme o motor. | Faltam ensaios de interrupção, promoção e reconexão em topologia replicada. |
| 14 | Assistente lógico PostgreSQL, Data Pump, arquivamento WAL e histórico RMAN quando disponíveis. | Recuperação física, retenção contínua e ensaio de RPO/RTO dependem da infraestrutura. |
| 15 | Sessão compartilhada ou própria, abas participantes, savepoints, duração observada pela IDE e contagem de auxiliares. | Limite de oito editores temporários por destino. Auxiliares de outros recursos têm ciclo próprio. |
| 16 | Filtros no servidor, ordenação múltipla, avanço por chave simples ou composta, desempate e conferência do original, edição e valor consultado no banco. | Avanço por chave para até oito campos numéricos, textuais ou UUID compatíveis. Ordenação personalizada usa posição. A conferência de outra sessão não vê dados ainda sem commit. |
| 17 | CSV, TSV, JSONL, mapeamento, validação, rejeições, retomada por posição ou chave primária completa e transferência entre resultados carregados. Exportação Oracle por lotes. | Preparação em memória. Sem posição persistida ou retomada transacional entre servidores. A conferência Oracle percorre a tabela inteira em lotes. |
| 18 | Capturas protegidas em disco e comparação por chave, colunas, constraints, dependências, código, índices, permissões e parâmetros. ADD seletivo e renomeação explícita de colunas compatíveis. Ordenação pelas FKs locais entre tabelas selecionadas. | Apenas colunas simples anuláveis de tipos aceitos, sem expressão padrão. Ciclos exigem revisão. Sem migração global de rotinas nem remoções automáticas. Capturas limitadas a 20 mil linhas, 200 mil células e 8 MiB de valores e títulos. |
| 19 | Calendário, fuso, próximas execuções, duração, responsável, histórico e falhas do Oracle Scheduler e pg_cron. | Acompanhamento em leitura. Não cria nem altera agendas. Os jobs habilitados continuam no servidor após fechar a IDE. |
| 20 | Histórico pessoal protegido e opcional, favoritos, busca, reabertura, fila protegida de pendências com conferência e retenção opcional de até 300 outras respostas no inventário e consulta de auditoria ou configuração de logs. | A referência OP é local. A conferência pelo operador não comprova o commit nem vincula automaticamente o registro à auditoria do servidor. |
| 21 | Formatação com prévia, trechos, busca em abas e arquivos SQL, consulta de fontes do catálogo, JOIN por FK e comparação de revisões Git. | A comparação requer Git no PATH e duas revisões no mesmo caminho local. São lidas até 60 revisões e 1 MiB de diferenças. A busca de views Oracle depende da versão e pode estar limitada aos primeiros 4.000 caracteres. |
| 22 | Modo por etapas, tempos, mensagens, posição e estado das alterações por transação. | Requer script compatível sem parâmetros. Resultado incerto exige conferência manual. |
| 23 | Diagrama com expansão, posições salvas, filtros, exportação e impacto em cadeia. | Até seis níveis e 128 tabelas de origem no diagrama. No impacto, até cinco níveis e 500 vínculos. SQL dinâmico pode ficar invisível. |
| 24 | Perfil, distribuição, duplicados, verificação de órfãos por coluna, comparação e máscaras para cópia/exportação. | Amostra das primeiras mil linhas ou leitura completa. Conferir toda a FK composta. Máscaras não ocultam o original da tela. |
| 25 | Prévia e validação de JSON, XML e hexadecimal, busca e comparação de valores carregados. **Salvar LOB…** no Oracle nativo lê um localizador em blocos e confere o tamanho antes de substituir o arquivo. | Sem edição incremental no banco de um LOB que excede o limite da célula. O caminho de localizador não se aplica ao OCI ou PostgreSQL. |
| 26 | Sobrecargas Oracle, múltiplos membros, modelos de blocos, prévia de cursor e comparação entre original, rascunho e servidor. | Cursor limitado a 100 linhas ou 1 MiB. Tipos compostos podem exigir ajuste do bloco. |
| 27 | Túneis manuais com OpenSSH do sistema, alias TNS de endereço único e Wallet PEM em conexão TCPS nativa com verificação. | SSH aceita DNS e IPv4, sem senha interativa nem leitura do config. Sem SSO ou Wallet com senha. mTLS com certificado obrigatório ainda requer ensaio. OCI exige cliente instalado. |
| 28 | Inventário de perfis, versões e saúde, comparação de parâmetros e consulta RAC. | Indicadores dependem de painéis abertos. Faltam ensaios entre CDB, PDB e RAC reais. |
| 29 | ASH, AWR, ADDM e SQL Monitor bloqueados até autorização explícita para o recurso. | O operador precisa verificar licença e privilégios. As consultas licenciadas ficaram fora dos ensaios. |
| 30 | Leitura assíncrona de indicadores externos, atraso, falha de coleta e alerta de bloqueios. | O produtor dos indicadores, retenção e alertas 24 horas ficam fora do processo da IDE. |

### Integração local de indicadores

Em **Saúde e atividade → Alertas e monitoramento externo**, selecione um JSON gerado por um coletor autorizado. Use o host, a porta e o banco da sessão. `collected_unix` é o instante da coleta em segundos UTC. O exemplo é fictício.

```json
{
  "source": "monitoramento da equipe",
  "host": "db.interno",
  "port": 5432,
  "database": "financeiro",
  "collected_unix": 1798639200,
  "checks": [
    {"name": "Cópia física", "ok": true, "detail": "Validação concluída"},
    {"name": "Retenção WAL", "ok": false, "detail": "Atraso acima da meta"}
  ]
}
```

O DBear relê o arquivo a cada 30 segundos enquanto o painel está visível. O limite é 256 KiB e 128 indicadores. A correspondência do destino evita misturar relatórios de servidores diferentes. Ela não autentica o coletor. Proteja o arquivo e sua pasta. Não inclua credenciais ou valores de clientes.

### Validação desta entrega

Validação em Windows x64 na árvore local baseada em `38a666a`. O pacote local foi compilado com a versão do projeto `0.1.0`, sem assinatura de atualização e sem publicação. O processo de empacotamento conferiu o SHA-256 de cada arquivo após a compactação.

| Verificação | Resultado local |
|---|---|
| Compilação e testes | `cargo fmt --all -- --check`, `cargo clippy --workspace --locked --all-targets -- -D warnings` e `cargo test --workspace --locked --quiet`. Na suíte padrão após a revisão da Central, **648 aprovados, 138 ignorados e nenhuma falha**. As contagens usam a listagem do Cargo. Na primeira entrega das 30 frentes, o roteiro `scripts/test-oracle.ps1 -ReleaseChecks -Tcps` terminou com sucesso. Os ensaios com infraestrutura abaixo rodam à parte e podem repetir testes da suíte. |
| PostgreSQL 18.7 | Instância descartável com acesso administrativo, teste de mudança de papel, isolamento de sessões, cadeia de três sessões, grade, backup e restore com cliente 18.7. Um segundo servidor com pg_cron 1.6 forneceu agenda e execuções concluídas e com falha. Também foi verificado o caso sem a extensão. |
| PostgreSQL e volume | Em `postgres_editor_csv_and_bounded_grid`, a grade e o editor exportaram 100.000 linhas. Cada arquivo teve 78.477.806 bytes. O teste conferiu cada chave e cada valor e preservou o arquivo anterior ao cancelar. A grade do editor reteve 76.546 linhas, 67.108.630 de 67.108.864 bytes. O pico observado de memória residente do processo desse teste foi 99.110.912 bytes. A medição inclui o teste e não representa uma estação em uso. |
| Oracle Free 23.26.4.0.0 | Driver nativo em ambiente descartável, com permissões de catálogo e auditoria para a Central DBA. Data Pump em schema próprio e delegado, PL/SQL, grade, transações e agenda com job real. TCPS com verificação de servidor e ensaio separado com CA em Wallet PEM. O login usou `0x4815`. Não houve login com verificador 10G. |
| Oracle XE 11g e OCI | Instant Client 19.33, transporte TCP, banco descartável. Em duas execuções, os cenários de Data Pump próprio e delegado passaram na primeira. Após uma interrupção de compilação durante o desenvolvimento, a segunda executou os demais grupos, incluindo 11 testes do driver legado, 12 de depuração, objetos inválidos, integração da interface, designer e catálogo. O roteiro da Central DBA em Oracle Free nativo não certifica todos os relatórios em XE 11g. |
| Oracle e volume | No nativo e no OCI, o cursor de exportação percorreu 20 mil linhas com 3.800 caracteres cada, além de 64 MiB. A verificação do cursor mede os lotes entregues ao exportador. No nativo, conferimos também a gravação individual de um BLOB de 5.000.000 bytes, CLOB e NCLOB Unicode, arquivo anterior preservado em localizador inválido e leitura posterior da grade. |
| Comparação, transferência e operações | Nos dois motores, uma mudança externa após a captura impediu a aplicação do SQL gerado. Retomada com chave composta em tabela de 1.200 linhas, divergência e duplicidade. No PostgreSQL houve também gravação e repetição do lote sem nova inserção. Testes de persistência no Windows conferiram sigilo, reabertura, rejeição de arquivo inválido e ausência de reenvio. |
| Navegação na Central DBA | Repetidos os testes específicos com PostgreSQL 18.7 e Oracle Free 23.26.4.0.0 locais. Incluem abrir a coluna com o Explorador fechado, reusar o inspetor da tabela, acessar Dados, navegar de tabelas para índices e voltar à seleção original. Um teste local gravou a seleção e a grade filtrada em CSV e verificou os valores gravados. |
| Ações de manutenção | No PostgreSQL descartável, o teste percorreu nove relatórios e usou uma transação revertida para conferir o SQL gerado. Em ensaios separados pelo cliente do banco, VACUUM com ANALYZE e REINDEX CONCURRENTLY concluíram no PostgreSQL. No Oracle, a coleta de estatísticas com DBMS_STATS e a reconstrução do índice foram conferidas em tabela de teste. O índice terminou válido nos dois bancos. |
| Interface e ferramentas locais | Execução do exemplo `smoke` com a Central DBA em tema claro e escuro, inventário e comparação em 800 × 550 e 1260 × 790. Comparação Git de revisões locais. Encaminhamento local com OpenSSH do Windows, servidor de teste, chave do host conhecida e identidade temporária, incluindo encerramento da porta. |

**Reconexão sob demanda**

Ao atualizar a Central DBA ou Sessões depois de uma queda, o DBear tenta recuperar a leitura no mesmo workspace. O catálogo também pode reabrir a conexão auxiliar para confirmar a identidade de um objeto antes da navegação. Uma ação de manutenção ou de controle de sessão exige nova revisão. Consulte os [cenários de reconexão verificados](isolamento-workspace.md#como-foi-verificada-a-reconexão).

**Artefatos locais de Windows x64**

- `target/release/DBear-Reconexao.zip` · SHA-256 `DE3D6FC7106C9E8FC9BB76186DC5C6B8BBD67B5322D67D09D2CCDFE495772F0F`.
- `DBear.exe` incluído em `DBear-Reconexao.zip` · SHA-256 `0E6B7D87B1656BBC37783E4630D3BDB8067FAC728F15B8A4484ECA6CC3B44480`.

- `DBear.exe` incluído no pacote `DBear-Central-DBA.zip` · SHA-256 `3812B811079F651386259BB358A9BEA211F028AFC145DF9EC88B7823D7F3BAB2`.
- `target/release/DBear-Central-DBA.zip` · SHA-256 `A4F6B2F9B0DA7736DF3306B70E693578F48BD1F0647B29481B199F73C75D452D`.
- Pacote anterior preservado em `target/release/DBear-DBA-local.zip` · SHA-256 `D83B738280D4AA3FC1F4452FE85C8FC7F4DA6A58FD7432729B974645946AD795`.

Ficam fora da homologação desta entrega o uso de licenças opcionais Oracle, RAC e Data Guard reais, troca de primário, recuperação física com metas de tempo e perda de dados, Oracle 19c como **servidor**, mTLS obrigatório e medições na máquina de 4 GB e em RDP. Os resultados anteriores, a seguir, descrevem a revisão inicial.

## Como interpretar a análise

Revisei os fluxos da interface, os comandos que chegam aos provedores, a documentação, os testes e o processo de publicação. Considerei um recurso disponível quando encontrei um caminho na interface. Uma consulta administrativa pronta conta como consulta. Um editor de configuração também precisa validar, aplicar e conferir o resultado. A possibilidade de digitar SQL manualmente continua disponível em todos os casos permitidos pelo banco.

Na análise original, na suíte local `cargo test --workspace --locked --quiet`, **540 testes passaram, 125 ficaram ignorados e nenhum falhou**. Conferi as contagens pela listagem do Cargo. O Docker Desktop estava com o mecanismo Linux indisponível. Esta revisão não executou integrações com servidores PostgreSQL ou Oracle, nem ensaios em hardware de baixo desempenho. Os casos de aceite abaixo são propostas. Os resultados anteriores citados pertencem aos roteiros do repositório.

| Prioridade | Decisão proposta |
|---|---|
| P0 | Corrigir antes de ampliar o uso com escrita e privilégios administrativos em produção. |
| P1 | Entregar o conjunto principal para plantão, administração e mudanças de dados e estrutura. |
| P2 | Ampliar a produtividade e a operação recorrente após os fluxos principais. |
| Por ambiente | Antecipar quando a infraestrutura do cliente depender do recurso. |

## O que aproveitar

| Área | O que existe no DBear | Principal limite atual |
|---|---|---|
| Conexões | Perfis simultâneos, schema de origem, identidade de sessão, produção, TLS, TCPS nativo, cofre do Windows e restauração da área de trabalho. [Contexto](../crates/database/src/lib.rs#L133) e [isolamento](isolamento-workspace.md). | As abas SQL de um perfil compartilham sessão e transação. A marca de produção orienta o operador. As permissões são do servidor. |
| Editor e rotinas | Sugestões do catálogo, navegação com Ctrl+clique, parâmetros, expressões regulares, marcadores, scripts, edição vinculada e [depuração nos dois bancos](depuracao.md). Oracle já tem [recompilação e diagnóstico de inválidos](../crates/app/src/invalid_objects.rs). | O editor substitui parâmetros por literais. Há dependências específicas para depurar. O histórico em memória guarda até 40 envios por conexão, cada um de até 256 KiB. [Histórico](../crates/app/src/model.rs#L1527). |
| Objetos | Designer, DDL, referências e dependências, estatísticas, permissões e diagrama de chaves estrangeiras. Há verificação de alteração externa em definições vinculadas no [PostgreSQL](../crates/postgres/src/definition.rs#L211) e no [Oracle](../crates/oracle/src/invalid/editor.rs#L34). | O [diagrama](../crates/app/src/diagram.rs#L155) parte de uma tabela e das ligações diretas. Falta comparar ambientes e reunir o impacto de um conjunto de mudanças. |
| Dados | Grade virtualizada, lotes, detecção de origem, edição revisada, conflitos, cancelamento e [exportação CSV](grades.md). Há leitura adiada de LOBs no Oracle nativo. | A ordenação e o filtro locais só cobrem linhas carregadas. O cursor Oracle também limita o volume acumulado na exportação. |
| Diagnóstico | Monitor em sessão auxiliar, SQL, cliente, espera, cancelamento e encerramento com revalidação do alvo. Consultas de bloqueio e [plano em texto](../crates/app/src/sessions.rs#L504). | Falta correlacionar sessões, bloqueadores, custos, histórico e planos. Os dois motores fornecem evidências diferentes para o plano. |
| PostgreSQL | [Menu administrativo](../crates/explorer/src/menu.rs#L409), parâmetros, papéis, políticas RLS, manutenção, publicações, assinaturas, dump e restauração. | Parte das ações abre um SELECT ou gera SQL. Faltam privilégios efetivos, configuração por escopo, progresso e saúde da replicação. |
| Oracle | [Menu administrativo](../crates/explorer/src/menu/oracle.rs#L86), NLS, tablespaces, estatísticas, scripts de manutenção, monitor, Data Pump, PL/SQL e DBMS_OUTPUT. | A visão é principalmente do schema, serviço e instância local. Faltam administração completa de usuários, parâmetros de instância, arquivos, capacidade e jobs. |

## P0 · Corrigir os riscos de operação

### 01. Proteger os valores dos parâmetros SQL

O [modal](../crates/app/src/parameters.rs#L110) transforma entradas em literais. Ao confirmar, o [editor](../crates/app/src/model.rs#L1482) guarda os valores antes de conectar e entrega o SQL expandido ao histórico volátil. As [preferências](../crates/app/src/preferences.rs#L60) incluem esses valores no [JSON local](../crates/settings/src/lib.rs#L125). Isso é diferente do armazenamento da senha de conexão no cofre. A remoção do perfil limpa o histórico, mas não encontrei limpeza equivalente dos parâmetros.

- Manter o modal a cada execução, o texto original e o último valor confirmado dos campos comuns. Acrescentar **Sensível**, **Não lembrar** e **Limpar valores deste perfil**. Remover a retenção de parâmetros sensíveis e ocultá-los em históricos, prévias exportáveis e diagnósticos.
- Migrar os valores comuns existentes para armazenamento protegido por usuário, aproveitando a [proteção do workspace](../crates/settings/src/workspace.rs) no Windows. Tratar falha de migração e remoção de perfil. A [DPAPI](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata) é uma opção já usada pelo aplicativo.
- Adotar parâmetros tipados enviados pelo driver nos comandos compatíveis. Distinguir texto `001`, número, data, decimal, texto `NULL` e nulo. Indicar os casos que ainda dependem de substituição literal. Preservar scripts com controle transacional próprio.

**Aceite.** Com valores fictícios, cancelar, confirmar, reabrir a IDE e remover o perfil. Conferir que o campo comum é recuperado apenas no destino certo, que o sensível volta vazio e que o marcador permanece no histórico. Verificar os arquivos gerados pelo teste. Esse controle local não determina o que o servidor registra.

### 02. Explicitar o que foi copiado e verificar a restauração

O [formulário PostgreSQL](../crates/app/src/backup.rs#L160) copia o schema efetivo para a operação. O [provedor](../crates/postgres/src/backup.rs#L242) passa `--schema` ao gerar e restaurar. **Estrutura e dados** escolhe o conteúdo daquele schema. O formulário já menciona o escopo, mas o [guia](../README.md#L230) fala em cópia completa. A checagem própria do arquivo lê o cabeçalho `PGDMP`. A execução também depende do resultado do utilitário. Uma dependência de outro schema pode ficar de fora, como explica o [pg_dump](https://www.postgresql.org/docs/18/app-pgdump.html).

No Oracle, o [Data Pump](../crates/oracle/src/pump.rs#L97) opera em modo `SCHEMA`, usa o schema corrente da conexão preparada e ignora tabelas existentes na importação. O [guia](../README.md#L148) descreve o usuário conectado. Em um workspace delegado, usuário e proprietário podem divergir.

- Alinhar nomes do menu, arquivo sugerido, revisão, mensagem final e documentação. Separar **escopo** de **conteúdo**. Exibir origem, destino, schema, dependências externas detectáveis e objetos que serão ignorados ou substituídos.
- Antes do restore PostgreSQL, listar o conteúdo, conferir a versão dos utilitários, identificar o que o filtro seleciona e recusar seleção vazia. Avaliar `--list` e `--strict-names` do [pg_restore](https://www.postgresql.org/docs/18/app-pgrestore.html). Permitir inspecionar SQL de arquivos de origem conhecida. O inventário não comprova a segurança do conteúdo.
- Confrontar objetos esperados e restaurados, erros, índices, constraints, permissões esperadas e amostras de dados. Distinguir processo concluído, restauração verificada, incompleta e resultado desconhecido.

**Aceite.** Usar dois schemas com tabelas homônimas, uma dependência externa e destino vazio. Repetir com schema ausente no arquivo, conflito, cancelamento e Oracle delegado. Conferir o schema vizinho, os objetos ignorados e o relatório. Partir do [teste PostgreSQL de escopo](../crates/postgres/tests/backup.rs#L209) e do [teste Oracle](../crates/oracle/tests/admin.rs#L195).

### 03. Unificar a revisão de operações em produção

O [editor SQL](../crates/app/src/model.rs#L1451) confere a seleção, a aba e o destino. A [recompilação Oracle](../crates/app/src/oracle_object_editor.rs#L221) também trata produção. O designer já mostra [alertas e SQL de manutenção](../crates/app/src/designer/window.rs#L249), mas o [caminho de gravação](../crates/app/src/designer/editor.rs#L261) segue regras próprias.

- Para escrita real, reunir na revisão existente ambiente, servidor, banco ou serviço, contêiner, schema, identidade efetiva, transação, abas afetadas, SQL ou operação e risco de bloqueio ou perda de dados. Revalidar o alvo se o contexto mudar. Evitar confirmações repetidas para uma mesma decisão e manter as edições locais reversíveis sem atrito.
- Oferecer perfil de consulta com restrição das ações de escrita da IDE e indicação da proteção efetiva no servidor. Preservar SQL manual e permissões nativas. Não classificar uma consulta como segura apenas por começar com SELECT.
- Ao perder a resposta de uma gravação, mostrar a operação pendente de conferência, impedir reenvio automático e fornecer um roteiro de verificação. Após rollback, sinalizar dados e catálogo potencialmente desatualizados nas abas envolvidas, preservando os rascunhos.

**Aceite.** Trocar o destino durante a revisão, recriar uma tabela homônima, simular queda depois do envio e reverter uma alteração de outra aba. Nenhuma ação gerada deve atingir um alvo diferente. Considerar o [commit implícito de DDL Oracle](https://docs.oracle.com/en/database/oracle/oracle-database/19/sqlrf/COMMIT.html) mesmo quando o DDL falha.

### 04. Preservar a sessão diante de comandos incompatíveis

O [driver PostgreSQL](../crates/postgres/src/lib.rs#L708) encerra a sessão ao receber o fluxo incompatível de `COPY FROM STDIN` ou `COPY TO STDOUT`. Detectar essas modalidades no comando e no script antes do primeiro envio, com análise que respeite comentários, strings e blocos. Indicar a linha e oferecer o assistente de transferência quando estiver disponível.

**Aceite.** Um script com DML seguido de COPY interativo deve ser interrompido localmente antes de enviar o DML. Uma transação anterior continua acessível. Uma string contendo a palavra COPY continua executável.

### 05. Determinar capacidades e identidade por sessão

A [matriz comum](../crates/database/src/engine.rs#L14) identifica o motor. Já há verificações pontuais de versão e privilégio. Porém, o [catálogo OCI](../crates/oracle/src/legacy/catalog.rs#L23) marca todo acesso OCI como legado. O [designer](../crates/app/src/designer/oracle.rs#L310) aplica a regra antiga de nomes e o [monitor OCI](../crates/oracle/src/legacy/sessions.rs#L50) recusa cancelar SQL de outra sessão, inclusive quando o cliente é usado com um servidor moderno.

Resolver cada recurso por versão, compatibilidade, driver, extensão, contêiner, privilégios e configuração autorizada. Diferenciar **disponível**, **sem permissão**, **incompatível**, **não configurado** e **desconhecido**. Mostrar como verificar o requisito. No PostgreSQL, separar login de papel efetivo após `SET ROLE`, além do [contexto já validado](../crates/postgres/src/lib.rs#L365). O [PostgreSQL distingue as duas identidades](https://www.postgresql.org/docs/18/functions-info.html).

**Aceite.** Repetir com usuário comum e administrador, trocar papel, reconectar e comparar servidor moderno por dois drivers. Os recursos básicos continuam utilizáveis se faltar acesso às visões administrativas.

### 06. Tornar a homologação reproduzível

O [fluxo de publicação](../.github/workflows/release-windows.yml#L87) já usa bancos descartáveis. O grupo [ReleaseChecks](../scripts/test-oracle.ps1#L113) não inclui o [teste de backup e restore PostgreSQL](../crates/postgres/tests/backup.rs#L62), que é optativo. Incluir essa execução com utilitários compatíveis, restore Oracle delegado, conta restrita, interrupção de rede e verificação de ausência de dados sensíveis nos artefatos.

**Aceite.** Cada versão candidata registra commit, binário, servidor, driver, transporte, permissões, testes executados e casos pendentes. Publicar a cobertura por função. Uma conexão bem-sucedida não valida depuração, monitoramento, escrita nem recuperação.

## P1 · Ferramentas para o trabalho diário

### 07. Sessões, transações e cadeia de bloqueios

Ampliar o [gerenciador existente](../crates/app/src/session_monitor.rs#L217). Em uma mesma aba, mostrar a árvore de quem bloqueia quem, o número de sessões afetadas, a espera mais longa, o objeto quando identificável, a duração da transação, o último SQL conhecido e o cliente. Diferenciar SQL ativo de último SQL, espera de bloqueio de outras esperas e cancelamento da consulta de encerramento da sessão.

| PostgreSQL | Oracle |
|---|---|
| Relacionar [atividade](../crates/postgres/src/sessions.rs#L5), locks e [pg_blocking_pids](https://www.postgresql.org/docs/18/functions-info.html). Incluir esperas por transação e bloqueadores múltiplos. A consulta atual do menu limita os locks ao banco atual e não explica toda a cadeia. | Usar os indicadores válidos de [V$SESSION](https://docs.oracle.com/en/database/oracle/oracle-database/19/refrn/V-SESSION.html) e dados transacionais acessíveis. Aos [detalhes de SID, serial e instância](../crates/app/src/sessions.rs#L555), acrescentar contêiner, SQL_ID, execução e cursor filho. O [driver](../crates/oracle/src/sessions.rs#L8) já coleta parte desses dados. Sinalizar um bloqueador fora da instância visível. |

**Aceite.** A segura uma linha. B segura outra e espera A. C espera B. A tela identifica A como origem e B como bloqueada e bloqueadora. Após liberar A, a cadeia desaparece. Um alvo trocado ou expirado invalida a ação. Permitir registrar um instantâneo anonimizado, inclusive quando o operador só puder observar.

### 08. Saúde da instância e consultas de maior impacto

Oferecer um painel por conexão com sessões ativas e ociosas em transação, esperas, transações por segundo, leituras, gravações, temporários, falhas e saturação de conexões, conforme disponibilidade. Associar cada métrica à sua fonte, unidade, intervalo e horário da última coleta. Exibir CPU do host e espaço do sistema operacional somente quando houver fonte autorizada.

- **PostgreSQL.** Usar as [estatísticas nativas](https://www.postgresql.org/docs/18/monitoring-stats.html) e, quando habilitado, [pg_stat_statements](https://www.postgresql.org/docs/18/pgstatstatements.html). Agrupar por banco, usuário e identificador da consulta. Sem a extensão, manter a atividade atual e explicar a cobertura reduzida.
- **Oracle.** Usar [V$SQLSTATS](https://docs.oracle.com/en/database/oracle/oracle-database/19/refrn/V-SQLSTATS.html) quando acessível, correlacionando SQL_ID, instância, contêiner e plano disponível. Distinguir tempo acumulado de trabalho paralelo do tempo percebido por quem executou.
- **Nos dois.** Ordenar por tempo total, média por execução, chamadas, leituras e linhas no intervalo. Calcular a média do período pela diferença dos tempos dividida pela diferença das chamadas, quando válida. Tratar contadores reiniciados, consultas removidas do cache e lacunas de coleta. Não inferir percentis de médias cumulativas.

**Aceite.** Uma consulta rápida executada milhares de vezes pode liderar o tempo total, enquanto uma execução isolada lidera a média. A tela explica as duas conclusões e sinaliza a perda de continuidade após reinício. Com coleta desligada, não há consultas periódicas.

### 09. Plano visual e comparação de desempenho

Abrir o plano da seleção do editor, da sessão ou de uma captura. Oferecer árvore navegável e texto original, filtros, predicados, índices usados, linhas estimadas e observadas, repetições, tempo, leituras e uso de temporários quando o banco os fornecer. Destacar diferenças de cardinalidade e mudanças de estratégia entre duas capturas do mesmo motor. Mostrar quando usuário, schema, estatísticas, parâmetros ou origem do plano diferem.

- O [monitor PostgreSQL](../crates/postgres/src/sessions.rs#L82) já faz uma estimativa textual para um SELECT compatível do mesmo banco e usuário. Usar formato estruturado para visualização. Manter **Estimar** como ação padrão e **Executar e medir** como ação explícita. [EXPLAIN ANALYZE](https://www.postgresql.org/docs/18/sql-explain.html) realmente executa a instrução e pode ter efeitos. Nunca repetir automaticamente o SQL de uma sessão observada.
- O [monitor Oracle](../crates/oracle/src/sessions.rs#L168) consulta um cursor existente. Preservar esse caminho, exibir SQL_ID, child e hash do plano, diferenciar estimativa de cursor observado e incluir estatísticas por operação somente quando disponíveis. Respeitar os requisitos de [DBMS_XPLAN](https://docs.oracle.com/en/database/oracle/oracle-database/19/arpls/DBMS_XPLAN.html) e os [limites atuais do alvo](../crates/database/src/lib.rs#L508). Para análise entre usuários, projetar uma consulta administrativa autorizada ao plano existente.

**Aceite.** Comparar uma consulta de teste antes e depois da criação de um índice. A tela mostra o que efetivamente mudou, preserva métricas ausentes como indisponíveis e não classifica toda varredura completa como defeito. Abrir um plano capturado não envia a consulta ao banco.

### 10 a 14. Administrar o servidor e a recuperação

| Entrega | O que implementar | Como comprovar |
|---|---|---|
| **10. Configuração por escopo** | Pesquisar parâmetro, descrição, unidade, limites, origem, padrão, valor salvo e efetivo. Comparar ambientes, gerar alteração e instrução de retorno, indicar recarga, nova sessão ou reinício. Reconsultar após aplicar. | Alterar um parâmetro de sessão e preparar outro que dependa de reinício. Mostrar a diferença entre salvo e ativo. Se alguém alterar o valor antes da aplicação, pedir nova revisão. |
| **11. Usuários e permissões efetivas** | Selecionar um usuário e descobrir a origem do acesso a um objeto. Fazer a consulta inversa por objeto. Editar associações e concessões em lote com prévia, impacto e conferência. Destacar privilégios indiretos, políticas e limites de visibilidade. | Revogar uma concessão direta mantendo acesso por um papel herdado. Explicar por qual caminho o acesso continua. Comparar com uma conexão de teste daquele usuário. |
| **12. Armazenamento e manutenção** | Exibir tamanho e crescimento por banco, schema, tabela, índice e partição. Cruzar uso, estatísticas e custo de manutenção. Mostrar progresso, bloqueios previstos, alternativas concorrentes compatíveis e histórico. | Localizar o objeto que mais cresceu, iniciar manutenção em teste e acompanhar fase e efeito. Diferenciar ausência de estatística de uso zero. |
| **13. Replicação e disponibilidade** | Identificar primário, réplica, origem de leitura, atraso de envio e aplicação, último dado recebido, retenção e falhas. Abrir inicialmente em leitura. | Simular atraso e interrupção da coleta. Diferenciar réplica atualizada, parada, sem telemetria e sem permissão. Atualizar a identidade após mudança de primário. |
| **14. Cópia lógica e recuperação** | Oferecer assistente administrativo separado para banco ou múltiplos schemas, seleção de objetos, dependências e conferência em destino isolado. Mostrar últimas cópias físicas, retenção, lacunas de logs e evidência de ensaio quando houver integração. | Restaurar em ambiente descartável, validar objetos e dados acordados, registrar último ponto recuperado e tempo de indisponibilidade. Comparar com as metas da equipe de perda máxima de dados e tempo de recuperação. |

#### Particularidades do PostgreSQL

- **Configuração.** Evoluir o [SELECT de parâmetros](../crates/explorer/src/menu.rs#L429) com `context`, unidade, fonte, limites e `pending_restart` de [pg_settings](https://www.postgresql.org/docs/18/view-pg-settings.html). Distinguir sessão, papel, banco e instância. Tratar [ALTER SYSTEM](https://www.postgresql.org/docs/18/sql-altersystem.html) como operação administrativa própria.
- **Acessos.** O sistema já [cria](../crates/app/src/designer/general.rs#L427) e [altera papéis](../crates/app/src/designer/alter.rs#L190) e consulta [ACLs de objetos](../crates/explorer/src/relation.rs#L191). Incluir [herança e SET ROLE](https://www.postgresql.org/docs/18/role-membership.html), PUBLIC, proprietário, permissões por coluna, [privilégios padrão para objetos futuros](https://www.postgresql.org/docs/18/sql-alterdefaultprivileges.html) e [RLS](https://www.postgresql.org/docs/18/ddl-rowsecurity.html). Separar permissão para consultar uma tabela da visibilidade das linhas.
- **Manutenção.** Acrescentar saúde do [autovacuum](https://www.postgresql.org/docs/18/routine-vacuuming.html), idade de transações, tuplas mortas estimadas, estatísticas antigas, índices inválidos ou possivelmente redundantes e [progresso nativo](https://www.postgresql.org/docs/18/progress-reporting.html). Exibir a janela observada antes de sugerir revisão de um índice. Incluir criação, anexação e desanexação de partições com prévia de impacto.
- **Disponibilidade.** Relacionar WAL, arquivamento, [slots](https://www.postgresql.org/docs/18/view-pg-replication-slots.html), réplicas físicas e assinaturas lógicas. Já existem [publicações e assinaturas](../crates/app/src/designer/general.rs#L146). Separar objetos globais, como papéis e tablespaces, do dump de um banco, conforme [pg_dumpall](https://www.postgresql.org/docs/18/app-pg-dumpall.html). Para [recuperação até um instante](https://www.postgresql.org/docs/18/continuous-archiving.html), integrar backup físico e WAL arquivado.

#### Particularidades do Oracle

- **Configuração.** Hoje a seção [Parâmetros](../crates/explorer/src/menu/oracle/properties.rs#L341) mostra NLS da sessão. Comparar [sessão](https://docs.oracle.com/en/database/oracle/oracle-database/19/refrn/V-PARAMETER.html), [instância](https://docs.oracle.com/en/database/oracle/oracle-database/19/refrn/V-SYSTEM_PARAMETER.html) e [SPFILE](https://docs.oracle.com/en/database/oracle/oracle-database/19/refrn/V-SPPARAMETER.html). Indicar se o parâmetro é alterável no PDB, na sessão ou no sistema e quando entra em vigor.
- **Acessos.** Incluir usuários locais e comuns onde aplicável, papéis ativos e padrão, privilégios de sistema e objeto, [opções de concessão](https://docs.oracle.com/en/database/oracle/oracle-database/19/sqlrf/GRANT.html), perfis, quotas, expiração e estado da conta. Preservar o escopo do contêiner e indicar informação incompleta.
- **Armazenamento.** Relacionar [tablespaces](https://docs.oracle.com/en/database/oracle/oracle-database/19/refrn/DBA_TABLESPACE_USAGE_METRICS.html), datafiles, limites de autoextensão, segmentos, TEMP e UNDO. Ampliar os [scripts atuais](../crates/explorer/src/menu/oracle.rs#L270) de estatísticas e índices com acompanhamento por [operações longas](https://docs.oracle.com/en/database/oracle/oracle-database/19/refrn/V-SESSION_LONGOPS.html) quando houver dados. Incluir partições e índices inutilizáveis.
- **Disponibilidade.** Onde houver [Data Guard](https://docs.oracle.com/en/database/oracle/oracle-database/19/refrn/V-DATAGUARD_STATS.html), mostrar atraso de transporte e aplicação com a idade da medição. No Data Pump, oferecer seleção, remapeamento de schema e tablespace, acompanhamento após reconexão e relatório de itens ignorados. Separar a importação lógica da [validação dos backups físicos pelo RMAN](https://docs.oracle.com/en/database/oracle/oracle-database/19/bradv/validating-database-files-backups.html). Validar o backup e ensaiar uma recuperação são verificações distintas.

### 15 a 18. Manipular dados e promover mudanças

| Entrega | O que implementar | Como comprovar |
|---|---|---|
| **15. Sessões independentes e transações** | Manter a sessão compartilhada e oferecer **Nova aba em sessão própria**. Mostrar identificador, isolamento, leitura, tempo e ociosidade da transação, abas participantes e savepoints compatíveis. Controlar o limite de conexões auxiliares. | Deixar uma edição sem commit em A e consultar em B, sob o mesmo perfil e sessões distintas. Reverter B sem desfazer A. Em abas compartilhadas, continuar mostrando o efeito conjunto. |
| **16. Grade para grandes volumes** | Na aba Dados, filtros tipados no servidor, ordenação por várias colunas, paginação por chave estável e opção de leitura consistente. Avisar quando a ordem for instável. Distinguir filtro local e consulta ao servidor. Revisar por chave os valores original, editado e atual do banco, inclusive linhas ocultas. | Encontrar um registro fora da primeira página, navegar durante inserção concorrente e tratar conflito de dois editores sem sobrescrever a outra alteração. Preservar SQL avulso. [Paginação atual](../crates/database/src/engine.rs#L71) e [revisão da grade](../crates/data-grid/src/edit.rs#L524). |
| **17. Importação, exportação e transferência** | CSV configurável, JSON por linha, mapeamento de colunas e tipos, área temporária de carga, rejeitados por motivo e cópia entre perfis. Tratar precisão, fuso, codificação, nulos, textos vazios e LOBs. Exibir o que será confirmado em cada lote e permitir retomar quando houver chave confiável. | Transferir um volume superior ao limite da grade. Cancelar no meio, preservar o arquivo anterior, retomar sem duplicar linhas e conciliar origem, destino e rejeitados. Para cópia entre motores, mostrar conversões com possível perda. |
| **18. Comparação de schema e dados** | Comparar ambientes do mesmo motor ou capturas salvas. Mostrar diferenças de colunas, índices, constraints, código, dependências, permissões e linhas por chave. Separar renomeação de remoção. Ordenar a migração por dependência, revisar SQL, registrar etapas irreversíveis e detectar mudanças externas antes de aplicar. | Comparar homologação e produção, selecionar só duas mudanças e gerar script. Alterar o alvo antes da aplicação para comprovar a detecção de divergência. Aplicar em cópia, comparar de novo e explicar qualquer diferença restante. |

**Ponto técnico do item 17.** O [exportador](../crates/app/src/csv_export.rs#L68) já escreve em lotes e recusa uma página parcial. Os cursores [Oracle nativo](../crates/oracle/src/query.rs#L113) e [OCI](../crates/oracle/src/legacy/query.rs#L105) descontam as linhas de um limite acumulado de 64 MiB por consulta. A exportação inteira pode parar mesmo com pouca memória ocupada pelo gravador. Implementar um caminho de leitura com orçamento por lote, mantendo os limites da grade e sem repetir o SQL do editor. A medida usa a representação das linhas em memória, portanto o tamanho final do CSV pode diferir.

Referências de interação úteis são a [visualização de planos](https://dbeaver.com/docs/dbeaver/Query-Execution-Plan/) e o [mapeamento de importação](https://dbeaver.com/docs/dbeaver/Data-import/) do DBeaver, além da [comparação com geração de script](https://www.pgadmin.org/docs/pgadmin4/latest/schema_diff.html) do pgAdmin. O DBear pode integrar esses fluxos às abas de resultados, ao designer e à revisão de SQL que já existem.

## P2 · Produtividade e operação recorrente

| Entrega | Função e resultado esperado |
|---|---|
| **19. Jobs e alertas** | Calendário, próximas execuções, fuso, duração, resultado e falhas. Integrar [Oracle Scheduler](https://docs.oracle.com/en/database/oracle/oracle-database/19/refrn/DBA_SCHEDULER_JOB_RUN_DETAILS.html) e agendadores disponíveis no PostgreSQL. Identificar quem executa cada tarefa. Fechar o DBear deve deixar claro quais tarefas e alertas continuarão funcionando no servidor. |
| **20. Histórico e auditoria** | Histórico pessoal opcional protegido, pesquisável por conexão, duração, objeto e erro, com expiração, favoritos e reabertura de rascunhos fechados. Separadamente, consultar trilhas de auditoria do servidor e registrar o resultado das operações administrativas da IDE com usuário, alvo, horário e identificador de mudança. Distinguir autoria confirmada no servidor de anotações locais. |
| **21. Editor e projetos SQL** | Formatação por dialeto com prévia, trechos reutilizáveis, pesquisa em arquivos e fontes do catálogo, referências, navegação de volta, completamento de JOIN por FK e avisos sobre SQL potencialmente amplo. Integrar pastas versionadas e comparação de revisões. Preservar strings, hints, comentários e blocos PL/SQL e PL/pgSQL. |
| **22. Execução de scripts por etapas** | Modo opcional com tempo, linhas, mensagens, posição do erro e fronteiras de transação por instrução. Gerar relatório de alterações confirmadas, revertidas ou incertas. Preservar a execução nativa e não retomar automaticamente uma etapa cujo resultado ficou desconhecido. |
| **23. Modelagem e impacto** | Diagrama com várias tabelas, expansão por níveis, filtros, layouts salvos e exportação. Exibir cadeia de dependências entre views, rotinas, triggers, tipos e sinônimos antes de alterar ou excluir. Identificar referências externas, invisíveis ou possivelmente dinâmicas que o catálogo não consegue resolver. |
| **24. Análise e qualidade dos dados** | Perfil de colunas com nulos, distintos, mínimos, máximos, distribuição, duplicados e possíveis órfãos. Oferecer amostra ou leitura completa com previsão de custo. Comparar dois resultados por chave e indicar cobertura parcial. Permitir ocultar valores sensíveis antes de copiar ou exportar. |
| **25. Valores complexos e volumes grandes** | Editores e visualizadores de JSON, XML, binários e texto longo com validação, busca, diferenças, prévia parcial e gravação em arquivo por blocos. Acrescentar planilhas quando houver demanda. Demonstrar que um único LOB grande não bloqueia a interface nem é salvo truncado. |
| **26. Desenvolvimento de rotinas** | Ampliar o depurador existente com seleção de sobrecargas e membros de packages, parâmetros compostos, visualização de cursores retornados, navegação entre corpo e especificação e comparação entre definição original, rascunho e servidor. O [fluxo atual](depuracao.md#L124) já aceita blocos manuais nos casos complexos. |

## Recursos por ambiente

| Entrega | Quando antecipar | Limite de escopo |
|---|---|---|
| **27. Conectividade corporativa** | Banco acessível apenas por bastion, túnel SSH, certificado cliente, Oracle Wallet, alias TNS ou autenticação integrada. | Separar suporte por driver. Manter configuração direta e portátil para quem não usa essas opções. O [modo OCI](oracle-legado.md) depende do cliente compatível instalado. |
| **28. Operação de vários servidores** | Equipes que cuidam de múltiplas instâncias, clientes ou PDBs. | Inventário, versões, divergências de parâmetros e indicadores consolidados inicialmente em leitura. Abrir uma conexão administrativa explícita para cada intervenção. Incluir RAC e visão entre contêineres quando o ambiente permitir. |
| **29. Diagnóstico Oracle especializado** | Cliente com acesso e autorização para usar os recursos específicos da sua edição e contrato. | Manter desativadas por padrão as integrações com AWR, ASH, ADDM e monitoramento SQL em tempo real. Conferir a [licença aplicável](https://docs.oracle.com/en/database/oracle/oracle-database/19/dblic/Licensing-Information.html) para cada função. Ter acesso técnico a uma visão não comprova o direito de uso. |
| **30. Integração com a operação contínua** | Exigência de alertas 24 horas, retenção centralizada, recuperação física ou atendimento de incidentes com a estação desligada. | Consumir indicadores e estado de ferramentas autorizadas de backup, logs e observabilidade. Exibir origem, atraso e falhas de coleta. Deixar failover, reinício e recuperação destrutiva fora da primeira versão dessas telas. |

## Ordem de entrega

| Etapa | Itens | Demonstração para decidir se a etapa terminou |
|---|---|---|
| 1. Operação segura | 01–06 | Um operador conhece o destino e os efeitos de uma alteração, preserva os segredos de teste e consegue verificar a restauração de um schema isolado. |
| 2. Plantão | 07–09 | Durante uma consulta lenta, identifica bloqueio ou custo de execução, localiza a sessão, encontra o SQL e compara planos com evidências. |
| 3. Administração | 10–14 | Explica um acesso, revisa uma configuração, acompanha manutenção, verifica réplica e apresenta evidência de recuperação. |
| 4. Dados e mudanças | 15–18 | Compara dois ambientes, revisa e ensaia a mudança, transfere dados e confere o resultado sem cruzar sessões. |
| 5. Especialização | 19–30 conforme uso | O fluxo mais frequente da equipe deixa de exigir exportações manuais ou troca de ferramenta, com teste nos servidores efetivamente usados. |

### Como encaixar na IDE

- **Administrar** no Explorador abre as abas de saúde, sessões, consultas, parâmetros, acessos, armazenamento, replicação, jobs e recuperação. Identificar sempre se os dados cobrem schema, banco, serviço, PDB, instância ou cluster. Usar os menus de contexto dos objetos para análise de impacto, comparação e transferência.
- **Consulta** ganha plano da seleção e sessão própria. **Dados** diferencia a busca nas linhas carregadas da pesquisa no banco. Os fluxos de escrita reaproveitam as revisões existentes. Evitar ampliar a barra principal a cada recurso.
- **Implementação.** Estender os [contratos comuns](../crates/database/src/engine.rs#L144) e os [comandos e eventos](../crates/database/src/lib.rs#L546). Manter consultas de diagnóstico e interpretação das métricas nos provedores. Reutilizar a sessão auxiliar onde compatível, limitar coletas simultâneas e descartar respostas de uma conexão anterior. Manter operações de servidor separadas da sessão de edição. Parâmetros de sessão precisam atingir exatamente a sessão escolhida.
- **Desempenho.** Abrir os painéis sob demanda. Coletar apenas os indicadores visíveis ou explicitamente ativados, com pausa, prazo, histórico limitado e recuo após falha. Para monitoramento contínuo, delegar a coleta ao servidor ou serviço da equipe. Medir o custo também no banco.

### Critérios para chamar a versão de pronta

1. **Segurança operacional.** Dois perfis com objetos homônimos, papéis diferentes e uma reconexão durante a operação. Nenhuma escrita cruzada ou repetição após resposta incerta. Cobrir alterações por menu, teclado, grade, script e designer.
2. **Incidente reproduzível.** Testar a cadeia A → B → C, consulta de alto custo, transação ociosa e perda de privilégio. Registrar tempo até encontrar a causa e custo da coleta. O operador consegue distinguir métrica indisponível de zero.
3. **Dados recuperáveis.** Restaurar em outro destino e comparar inventário e dados de teste. Exportar volume superior a 64 MiB nos dois drivers Oracle e no PostgreSQL, verificar contagem e conteúdo e interromper uma segunda exportação. Registrar pico de memória do processo, não apenas as linhas retidas.
4. **Compatibilidade declarada.** Os [registros do projeto](isolamento-workspace.md#evidências-de-validação) citam PostgreSQL 18.7, Oracle Free 23.26 e XE 11.2 com Instant Client 19.33 em cenários específicos. Conferir Oracle 19c real, as [versões legadas pendentes](oracle-legado.md#L7) e o [login nativo com verificador 10G](oracle-autenticacao.md#L3) antes de anunciar suporte validado a essas combinações. Não extrapolar o teste de um driver para o outro.
5. **Fluidez.** Comparar com a versão anterior em Windows x64, inclusive no [equipamento de 4 GB previsto](homologacao.md#L5) e em RDP. Medir CPU ociosa, memória, latência de digitação, passagem do mouse pela árvore, primeira página, cancelamento e rolagem com o monitor aberto e fechado. Testar tema claro, escuro, teclado e janela de 800 × 550. Definir metas com a equipe a partir da medição no equipamento alvo.

**Decisão recomendada.** Usar as etapas 1 a 4 como referência de prontidão para a rotina geral de DBA. Trazer para essas etapas os requisitos específicos do ambiente. Manter a aprovação separada por motor e por tarefa, com o [roteiro de homologação](homologacao.md) e um registro das limitações que continuarem abertas.
