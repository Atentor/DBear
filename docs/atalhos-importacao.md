# Perfis e importação de atalhos

1. Abra **Preferências → Atalhos**. Se quiser guardar a configuração atual, clique em **Exportar**.
2. Escolha **Usar perfil** para experimentar os padrões de outra IDE ou clique em **Importar** para ler um arquivo.
3. Confira as mudanças na prévia e clique em **Aplicar**. O DBear volta à lista de comandos para você fazer os ajustes finais.
4. Clique em **Salvar** para ativar as novas teclas. **Cancelar** descarta as alterações da janela.

| Origem | Como o DBear aplica as teclas |
| --- | --- |
| Perfil de outra IDE | Começa com o padrão DBear e troca os atalhos dos comandos equivalentes. |
| INI do PL/SQL Developer, CSV do DBeaver ou JSON do pgAdmin | Usa a configuração atual como base. Troca as combinações dos comandos reconhecidos e preserva os demais, salvo conflitos. |
| JSON exportado pelo DBear | Restaura o perfil completo, inclusive comandos que você deixou sem teclas. |

Confira as transferências e os itens ignorados na prévia. Por exemplo, se o INI atribuir `Ctrl+H` a **Próxima aba**, a combinação deixa de abrir **Substituir**. Uma ação pode ter até quatro combinações. Se duas ações no mesmo contexto disputarem a mesma tecla no arquivo, o DBear aceita a primeira encontrada e informa a colisão.

## PL/SQL Developer da Allround Automations

Importe o arquivo `.ini` de preferências com a seção `[KeyConfig]`. O DBear lê somente os atalhos dessa seção. Cores, fontes, caminhos e opções de conexão ficam de fora. Este exemplo é suficiente para testar a importação.

```ini
[KeyConfig]
File / New / SQL Window=113
Session / Execute=16397
SQL Window: Execute current statement=16503
Session / Break=8219
Tools / Code Assistant=16416
```

Neste exemplo, `F2` cria uma consulta, `Ctrl+Enter` e `Ctrl+F8` executam a seleção ou o comando atual, `Shift+Esc` cancela a operação e `Ctrl+Espaço` abre as sugestões SQL.

No aplicativo de origem, [AutoSelect statement pode mudar o alcance de Execute](https://forums.allroundautomations.com/threads/execute-only-one-query-in-sql-window-without-selecting-its-text.12315/). Por segurança, as duas entradas de execução do exemplo respeitam a seleção ou o comando sob o cursor no DBear. Para executar o arquivo inteiro sem seleção, atribua a combinação desejada a **Executar seleção ou, se vazia, script inteiro**.

Os códigos são valores decimais de 16 bits. O byte inferior identifica a tecla virtual do Windows. Os bits `0x2000`, `0x4000` e `0x8000` representam Shift, Ctrl e Alt. A importação reconhece os nomes de comandos em inglês. Comandos específicos como gravar macros e criar uma Test Window aparecem como sem equivalente. Recortar, copiar, colar e sair continuam com os atalhos nativos.

## DBeaver

1. No DBeaver, entre em **Window → Preferences → User Interface → Keys**.
2. Selecione **Export CSV…** e salve o relatório de atalhos.
3. No DBear, importe o `.csv` gerado ou escolha o perfil **DBeaver** para usar os padrões.

O [DBeaver documenta os atalhos e o caminho da tela Keys](https://dbeaver.com/docs/dbeaver/Shortcuts/). A [exportação CSV do Eclipse](https://help.eclipse.org/latest/topic/org.eclipse.platform.doc.user/concepts/accessibility/keyboardshortcuts.htm) gera um relatório. O DBear interpreta as cinco colunas na ordem [usada pelo exportador](https://github.com/eclipse-platform/eclipse.platform.ui/blob/master/bundles/org.eclipse.ui.workbench/eclipseui/org/eclipse/ui/internal/keys/model/KeyController.java), com categoria, nome do comando, atalho, contexto e identificador. O identificador tem prioridade sobre a tradução do nome. Nos arquivos com quatro colunas, o DBear reconhece um conjunto menor de nomes em inglês e português.

O arquivo esperado é o CSV da tela de teclas. Arquivos de preferências gerais `.epf` e sequências como `Ctrl+K` seguido de `Ctrl+C` ficam de fora. No Windows, combinações reservadas para a área de transferência, como `Ctrl+Alt+Insert`, aparecem entre os itens ignorados.

## pgAdmin 4

O perfil **pgAdmin 4** adota as teclas da [Query Tool](https://www.pgadmin.org/docs/pgadmin4/latest/query_tool_toolbar.html) quando conflitam com as da [janela principal](https://www.pgadmin.org/docs/pgadmin4/latest/keyboard_shortcuts.html). Na consulta, `F5` executa a seleção ou o script e `Alt+Shift+Q` cancela a execução.

O comando [get-prefs do pgAdmin](https://www.pgadmin.org/docs/pgadmin4/latest/preferences.html) lista os identificadores das preferências. Para importar valores personalizados, use um arquivo `preferences.json` de implantação que contenha as teclas. O DBear lê os objetos de atalho em `preferences` dos módulos `sqleditor`, `editor`, `browser` e `debugger`. O exemplo abaixo define `Alt+F5` para executar a consulta atual.

```json
{
  "preferences": {
    "sqleditor:keyboard_shortcuts:execute_cursor": {
      "control": false,
      "alt": true,
      "shift": false,
      "key": { "key_code": 116, "char": "F5" }
    }
  }
}
```

O [formato de atalho da Query Tool](https://github.com/pgadmin-org/pgadmin4/blob/master/web/pgadmin/tools/sqleditor/utils/query_tool_preferences.py) inclui o código numérico da tecla e os modificadores. Todos esses campos são necessários. Outras preferências são ignoradas.

## Referência rápida dos perfis

Os perfis reproduzem comandos equivalentes do Windows. A execução segue as regras do DBear para a aba ativa. Os perfis de outras IDEs preservam os atalhos padrão do DBear para comandos sem correspondência, salvo quando há conflito.

| Perfil | Exemplos |
| --- | --- |
| [DBeaver](https://dbeaver.com/docs/dbeaver/SQL-Execution/) | `Ctrl+Enter` executa o comando ou seleção. `Alt+X` executa a seleção ou o script. |
| [pgAdmin 4](https://www.pgadmin.org/docs/pgadmin4/latest/keyboard_shortcuts.html) | `Alt+F5` executa a consulta atual. `Ctrl+Shift+M` confirma a transação e `Ctrl+Shift+R` a reverte. |
| [Oracle SQL Developer](https://docs.oracle.com/en/database/oracle/sql-developer/24.3/rptug/oracle-sql-developer-users-guide.pdf) | `Ctrl+Enter` executa o comando ou seleção. `F5` executa a seleção ou o script. `F8` abre o histórico. |
| [DataGrip](https://www.jetbrains.com/help/datagrip/reference-keymap-win-default.html) | `Ctrl+D` duplica a linha ou seleção. `Ctrl+Y` exclui a linha. `Ctrl+Alt+E` abre o [histórico de consultas](https://www.jetbrains.com/help/datagrip/run-a-query.html). |
| [SQL Server Management Studio](https://learn.microsoft.com/en-us/ssms/sql-server-management-studio-keyboard-shortcuts) | `F5` executa a seleção ou o script. `Ctrl+R` alterna os resultados. |

O limite por arquivo é 2 MiB. Os importadores de outras IDEs processam no máximo 8.192 entradas de atalho.
