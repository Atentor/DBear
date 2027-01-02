//! Bind Unix integrated logins to the selected SQL Server TCP endpoint.
//! The default TDS 0.5.0 GSSAPI context requests delegation and strips the
//! port from a generated SPN. Use its public per-login provider hook instead.

mod gss;

use database::{Profile, SqlServerAuth};
use mssql_tds::{
    connection::client_context::ClientContext,
    security::{
        IntegratedAuthConfig, SecurityContext, SecurityContextProvider, SecurityError,
        SspiAuthToken, make_spn,
    },
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(super) struct Provider {
    host: String,
    fixed_port: Option<u16>,
    authenticated: Arc<AtomicBool>,
}

pub(super) fn install(
    profile: &Profile,
    ctx: &mut ClientContext,
) -> Result<Option<Arc<Provider>>, String> {
    if profile.sql_server_auth != SqlServerAuth::Kerberos {
        return Ok(None);
    }
    let (host, instance) = profile.sql_server_endpoint()?;
    let provider = Arc::new(Provider {
        host: host.to_ascii_lowercase(),
        fixed_port: instance.is_none().then_some(profile.port),
        authenticated: Arc::default(),
    });
    ctx.security_context_provider = Some(provider.clone());
    Ok(Some(provider))
}

impl Provider {
    pub(super) fn verify(&self) -> Result<(), String> {
        if self.authenticated.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(
                "O SQL Server não concluiu a autenticação mútua Kerberos. A sessão foi encerrada."
                    .into(),
            )
        }
    }
}

impl SecurityContextProvider for Provider {
    fn create_context(
        &self,
        _: &IntegratedAuthConfig,
        server: &str,
        port: u16,
    ) -> Result<Box<dyn SecurityContext>, SecurityError> {
        // Called after TLS, including on login routing. Never send a ticket
        // to a different host or fixed port. SSRP resolves named instances.
        self.authenticated.store(false, Ordering::Release);
        if !self.host.eq_ignore_ascii_case(server)
            || port == 0
            || self.fixed_port.is_some_and(|fixed| fixed != port)
        {
            return Err(SecurityError::TargetUnknown(
                "O destino Kerberos mudou. Use o nome DNS completo e a porta do servidor final."
                    .into(),
            ));
        }
        let spn = make_spn(&self.host, None, port);
        Ok(Box::new(Context {
            initiator: gss::Initiator::new(&spn)?,
            spn,
            authenticated: self.authenticated.clone(),
        }))
    }
}

struct Context {
    initiator: gss::Initiator,
    spn: String,
    authenticated: Arc<AtomicBool>,
}

impl SecurityContext for Context {
    fn package_name(&self) -> &str {
        "Kerberos"
    }
    fn spn(&self) -> &str {
        &self.spn
    }
    fn is_complete(&self) -> bool {
        self.authenticated.load(Ordering::Acquire)
    }

    fn generate_token(
        &mut self,
        server_token: Option<&[u8]>,
    ) -> Result<SspiAuthToken, SecurityError> {
        let token = self.initiator.step(&self.spn, server_token)?;
        self.authenticated
            .store(token.is_complete, Ordering::Release);
        Ok(token)
    }
}

#[cfg(test)]
mod tests;
