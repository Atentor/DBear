//! Labels, stable file identifiers and factory defaults share a single source.
//! The groups also describe which views can receive the same keystroke.
macro_rules! commands {
    ($($group:ident $name:literal {
        $($action:ident $label:literal [$($key:literal),*] )*
    })*) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum Group { $($group,)* }
        impl Group {
            pub const ALL: &'static [Self] = &[$(Self::$group,)*];
            pub fn label(self) -> &'static str {
                match self { $(Self::$group => $name,)* }
            }
        }
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
        pub enum Action { $($( $action, )*)* }
        impl Action {
            pub const ALL: &'static [Self] = &[$($(Self::$action,)*)*];
            pub fn id(self) -> &'static str {
                match self { $($(Self::$action => stringify!($action),)*)* }
            }
            pub fn label(self) -> &'static str {
                match self { $($(Self::$action => $label,)*)* }
            }
            pub fn group(self) -> Group {
                match self { $($(Self::$action => Group::$group,)*)* }
            }
            pub(crate) fn defaults(self) -> &'static [&'static str] {
                match self { $($(Self::$action => &[$($key),*],)*)* }
            }
        }
    };
}

commands! {
    General "Geral" {
        NewConnection "Nova conexão" ["Ctrl+Shift+N"]
        NewQuery "Nova consulta" ["Ctrl+N"]
        OpenFile "Abrir arquivo SQL" ["Ctrl+O"]
        Save "Salvar objeto, grade ou arquivo" ["Ctrl+S"]
        SaveAs "Salvar script como" ["Ctrl+Shift+S"]
        CloseTab "Fechar aba" ["Ctrl+W", "Ctrl+F4"]
        CloseAll "Fechar todas as abas" ["Ctrl+Shift+W"]
        NextTab "Próxima aba" ["Ctrl+Tab"]
        PreviousTab "Aba anterior" ["Ctrl+Shift+Tab"]
        PinTab "Fixar ou desafixar aba" []
        RenameTab "Renomear aba" []
        Home "Voltar ao início" ["Alt+Home"]
        ToggleExplorer "Mostrar ou ocultar explorador" ["Ctrl+B"]
        Refresh "Atualizar seção ou catálogo" ["F5"]
        Sessions "Gerenciador de sessões" []
        ToggleTheme "Alternar tema" []
        Fullscreen "Tela cheia" ["Ctrl+F11"]
        Preferences "Configurar atalhos" ["Ctrl+Alt+K"]
    }
    Query "Consulta" {
        Execute "Executar comando ou seleção" ["Ctrl+Enter"]
        ExecuteScript "Executar script completo" ["Ctrl+Shift+Enter"]
        ExecuteSelectionOrScript "Executar seleção ou, se vazia, script inteiro" ["Alt+X"]
        Cancel "Cancelar operação" ["Ctrl+."]
        History "Histórico da conexão" ["Ctrl+Alt+H"]
        ToggleResults "Recolher ou expandir resultados" ["Ctrl+T"]
        FetchNext "Carregar próxima página" ["Alt+PageDown"]
        FetchAll "Carregar todas as linhas" ["Alt+End"]
        Commit "Confirmar transação (Commit)" ["Ctrl+Alt+Shift+K"]
        Rollback "Reverter transação (Rollback)" ["Ctrl+Alt+Shift+R"]
    }
    Editor "Editor SQL" {
        Complete "Mostrar sugestões SQL" ["Ctrl+Space"]
        FormatSql "Indentar seleção ou script SQL" ["Ctrl+Alt+F"]
        Find "Localizar" ["Ctrl+F"]
        Replace "Substituir" ["Ctrl+H"]
        FindNext "Próxima ocorrência" ["F3", "Ctrl+K"]
        FindPrevious "Ocorrência anterior" ["Shift+F3", "Ctrl+Shift+K"]
        ReplaceNext "Substituir próxima ocorrência" []
        GoToLine "Ir para linha" ["Ctrl+G", "Ctrl+L"]
        JumpPair "Ir para o par" ["Ctrl+Shift+["]
        SelectInside "Selecionar entre delimitadores" ["Ctrl+Shift+]"]
        Undo "Desfazer" ["Ctrl+Z"]
        Redo "Refazer" ["Ctrl+Y", "Ctrl+Shift+Z"]
        SelectAll "Selecionar tudo" ["Ctrl+A"]
        SelectLine "Selecionar linha" ["Ctrl+Shift+L"]
        SelectStatement "Selecionar comando SQL atual" ["Ctrl+Shift+A"]
        LineComment "Comentar ou descomentar linhas" ["Ctrl+/"]
        BlockComment "Comentar ou descomentar bloco" ["Ctrl+Shift+/"]
        Indent "Aumentar recuo" ["Tab"]
        Outdent "Diminuir recuo" ["Shift+Tab"]
        Duplicate "Duplicar linha ou seleção" ["Ctrl+D", "Shift+Alt+Down"]
        DeleteLine "Excluir linha" ["Ctrl+Shift+D"]
        MoveLineUp "Mover linha para cima" ["Alt+Up"]
        MoveLineDown "Mover linha para baixo" ["Alt+Down"]
        Uppercase "Converter para maiúsculas" ["Ctrl+Shift+U"]
        Lowercase "Converter para minúsculas" ["Ctrl+U"]
        ToggleBookmark "Alternar marcador" ["Ctrl+F2"]
        NextBookmark "Próximo marcador" ["F2"]
        PreviousBookmark "Marcador anterior" ["Shift+F2"]
        StartDocument "Início do documento" ["Ctrl+Home"]
        EndDocument "Fim do documento" ["Ctrl+End"]
        StartLine "Início da linha" ["Home"]
        EndLine "Fim da linha" ["End"]
        WordLeft "Palavra anterior" ["Ctrl+Left"]
        WordRight "Próxima palavra" ["Ctrl+Right"]
        DeleteNextWord "Excluir próxima palavra" ["Ctrl+Delete"]
        DeletePreviousWord "Excluir palavra anterior" ["Ctrl+Backspace"]
    }
    Grid "Grade" {
        GridFilter "Filtrar linhas" ["Ctrl+F"]
        GridSelectAll "Selecionar todas as células" ["Ctrl+A"]
        GridEdit "Editar célula" ["F2"]
        GridEditWindow "Editar em janela" ["Shift+Enter"]
        GridNull "Definir como NULL" ["Ctrl+Delete"]
        GridReset "Desfazer alteração" ["Ctrl+Z"]
        GridInsert "Inserir linha" ["Insert"]
        GridDelete "Excluir linha" ["Delete"]
        GridToggle "Alternar valor lógico" ["Space"]
        GridDuplicate "Duplicar linha" []
        GridCopyHeaders "Copiar com cabeçalhos" []
        GridExport "Exportar CSV" []
        GridMatch "Filtrar pelo valor da célula" []
        GridClearFilter "Limpar filtro" []
        GridCopyRows "Copiar linhas" []
        GridView "Visualizar célula" []
    }
    Explorer "Explorador" {
        ExplorerProperties "Propriedades do objeto" ["F4"]
        ExplorerRename "Renomear objeto" ["F2"]
        ExplorerDelete "Excluir objeto" ["Delete"]
        ExplorerCopySql "Copiar informações" ["Ctrl+Shift+C"]
        ExplorerOpenScript "Abrir script do objeto" []
        ExplorerSearch "Pesquisar no explorador" []
    }
    Debug "Depurador" {
        DebugContinue "Depurar ou continuar" ["F5"]
        DebugStop "Parar depuração" ["Shift+F5"]
        DebugBreakpoint "Alternar breakpoint" ["F9"]
        DebugStepOver "Avançar sem entrar" ["F10"]
        DebugStepInto "Entrar na chamada" ["F11"]
    }
}

impl Action {
    pub fn overlaps(self, other: Self) -> bool {
        use Group::*;
        match (self.group(), other.group()) {
            // The focused panel handles its keys before application actions.
            (Debug | Grid | Explorer, General) | (General, Debug | Grid | Explorer) => false,
            // A query can use F5 to run SQL, with refresh still available in
            // the explorer and other views.
            (Query, General) if other == Self::Refresh => !self.query_execution(),
            (General, Query) if self == Self::Refresh => !other.query_execution(),
            (General, _) | (_, General) => true,
            (Debug, Query) | (Query, Debug) => self == Self::Cancel || other == Self::Cancel,
            (Debug, _) | (_, Debug) => self.group() == other.group(),
            (Query, _) | (_, Query) => true,
            (a, b) => a == b,
        }
    }

    pub fn query_execution(self) -> bool {
        matches!(
            self,
            Self::Execute | Self::ExecuteScript | Self::ExecuteSelectionOrScript
        )
    }
}
