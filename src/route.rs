#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    All,
    AllSupporting(&'static str),
    FirstSupporting(&'static str),
    First,
}

pub fn route_request(method: &str) -> Route {
    match method {
        "initialize" | "shutdown" => Route::All,
        "textDocument/definition" => Route::AllSupporting("definitionProvider"),
        "textDocument/typeDefinition" => Route::AllSupporting("typeDefinitionProvider"),
        "textDocument/implementation" => Route::AllSupporting("implementationProvider"),
        "textDocument/declaration" => Route::AllSupporting("declarationProvider"),
        "textDocument/references" => Route::AllSupporting("referencesProvider"),
        "textDocument/documentHighlight" => Route::AllSupporting("documentHighlightProvider"),
        "textDocument/hover" => Route::AllSupporting("hoverProvider"),
        "textDocument/signatureHelp" => Route::AllSupporting("signatureHelpProvider"),
        "textDocument/codeAction" => Route::AllSupporting("codeActionProvider"),
        "textDocument/codeLens" => Route::AllSupporting("codeLensProvider"),
        "textDocument/inlayHint" => Route::AllSupporting("inlayHintProvider"),
        "textDocument/foldingRange" => Route::AllSupporting("foldingRangeProvider"),
        "textDocument/semanticTokens/full" => Route::FirstSupporting("semanticTokensProvider"),
        "textDocument/completion" => Route::AllSupporting("completionProvider"),
        "textDocument/documentSymbol" => Route::AllSupporting("documentSymbolProvider"),
        "workspace/symbol" => Route::AllSupporting("workspaceSymbolProvider"),
        "textDocument/formatting" => Route::FirstSupporting("documentFormattingProvider"),
        "textDocument/rangeFormatting" => Route::FirstSupporting("documentRangeFormattingProvider"),
        "textDocument/rename" => Route::FirstSupporting("renameProvider"),
        _ => Route::First,
    }
}

pub fn is_doc_sync(method: &str) -> bool {
    matches!(
        method,
        "textDocument/didOpen"
            | "textDocument/didChange"
            | "textDocument/didClose"
            | "textDocument/didSave"
    )
}

pub fn cap_enabled(caps: &serde_json::Value, cap: &str) -> bool {
    !matches!(
        caps.get(cap),
        None | Some(serde_json::Value::Null) | Some(serde_json::Value::Bool(false))
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatting_is_first() {
        assert_eq!(
            route_request("textDocument/formatting"),
            Route::FirstSupporting("documentFormattingProvider")
        );
    }

    #[test]
    fn completion_is_all() {
        assert_eq!(
            route_request("textDocument/completion"),
            Route::AllSupporting("completionProvider")
        );
    }

    #[test]
    fn signature_help_is_all_supporting() {
        assert_eq!(
            route_request("textDocument/signatureHelp"),
            Route::AllSupporting("signatureHelpProvider")
        );
    }

    #[test]
    fn feature_requests_route_to_supporting_upstreams() {
        assert_eq!(
            route_request("textDocument/inlayHint"),
            Route::AllSupporting("inlayHintProvider")
        );
        assert_eq!(
            route_request("textDocument/codeLens"),
            Route::AllSupporting("codeLensProvider")
        );
        assert_eq!(
            route_request("textDocument/foldingRange"),
            Route::AllSupporting("foldingRangeProvider")
        );
        assert_eq!(
            route_request("textDocument/semanticTokens/full"),
            Route::FirstSupporting("semanticTokensProvider")
        );
    }
}
