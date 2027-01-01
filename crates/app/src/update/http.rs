use std::time::Duration;
pub(super) fn get(url: &str, limit: u64) -> Result<Vec<u8>, String> {
    let api = url.starts_with("https://api.github.com/");
    let agent = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(if api { 0 } else { 5 })
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(if api { 20 } else { 180 })))
        .user_agent("DBear (Atentor/DBear)")
        .build()
        .new_agent();
    let mut response = agent.get(url).call().map_err(
        |_| "Não foi possível acessar o GitHub. A verificação será repetida automaticamente.",
    )?;
    if response.status() != 200 {
        return Err("Resposta inesperada do GitHub.".into());
    }
    response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|_| "Falha ao baixar os dados da atualização.".into())
}
