//! Superviseur (« watchdog ») : lance le relais et le **relance automatiquement** s'il s'arrête
//! ou cesse de répondre. C'est ce qui rend le relais « increvable » SANS service système ni
//! droits admin : un petit processus, en **std pur** (aucune dépendance, surface minimale = plus
//! il est bête, plus il est fiable), qui surveille un processus enfant.
//!
//! Deux signaux de panne couverts :
//! 1. **arrêt du processus** (crash, panic, échec de *bind*) → détecté par `try_wait`, on relance ;
//! 2. **gel** : le processus vit encore mais n'accepte plus de connexion sur son port → après
//!    quelques échecs de sonde consécutifs, on le tue (ce qui déclenche une relance propre).
//!
//! Entre deux relances : un **backoff** exponentiel borné (anti-emballement si le relais crashe
//! aussitôt lancé), remis à zéro dès que le relais a tourné sainement assez longtemps. Le relais
//! enfant est lancé **sans fenêtre** sur Windows.
//!
//! Ce qu'un watchdog utilisateur ne couvre PAS (et qu'un vrai service système couvrirait) :
//! tourner avant l'ouverture de session, et survivre si on tue le superviseur lui-même. Choix
//! assumé pour rester sans droits admin (cf. `docs/RELAY_DESIGN.md`).

use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use anyhow::Context;

use crate::config::Config;

/// Délai de base avant la première relance, doublé à chaque échec rapide…
const BACKOFF_BASE: Duration = Duration::from_secs(1);
/// …jusqu'à ce plafond.
const BACKOFF_MAX: Duration = Duration::from_secs(30);
/// Un relais qui tient au moins ça est jugé « sain » → on remet le backoff à zéro.
const HEALTHY_AFTER: Duration = Duration::from_secs(45);
/// Période entre deux contrôles de l'enfant (sortie + sonde de vie). Court = relance rapide.
const TICK: Duration = Duration::from_secs(1);
/// Délai laissé au relais pour démarrer avant de commencer à sonder le port.
const STARTUP_GRACE: Duration = Duration::from_secs(10);
/// Échecs de sonde consécutifs avant de déclarer le relais figé.
const UNHEALTHY_STRIKES: u32 = 3;

/// Lance le relais sous supervision. Boucle tant qu'on ne tue pas le superviseur.
pub fn run() -> anyhow::Result<()> {
    crate::telemetry::init();
    let exe = std::env::current_exe().context("localisation de l'exécutable du relais")?;
    let port = Config::load()?.port;
    tracing::info!("superviseur démarré (relais sur le port {port}) — relance auto activée");

    // Sur Windows, on rattache les enfants à un Job Object « kill on close » : si le superviseur
    // meurt (même tué brutalement), l'OS termine les enfants — pas d'orphelin qui squatte le
    // port. Sur Unix, ce sont systemd/launchd qui tuent l'arbre de processus.
    #[cfg(windows)]
    let job = create_kill_on_close_job();

    let mut backoff = Backoff::new();
    loop {
        // Si le port répond déjà, une instance tient le relais (la nôtre, ou un orphelin qui a
        // survécu à un superviseur tué) : ne pas en lancer une 2e qui échouerait au bind en
        // boucle. On patiente et on re-teste au tick suivant.
        if port_alive(port) {
            tracing::info!("relais déjà actif sur le port {port} — pas de nouvelle instance");
            std::thread::sleep(TICK);
            continue;
        }
        let started = Instant::now();
        match spawn_relay(&exe) {
            Ok(child) => {
                #[cfg(windows)]
                if let Some(job) = &job {
                    use std::os::windows::io::AsRawHandle;
                    // best-effort : un échec d'assignation ne coûte que le kill-on-close.
                    let _ = job.assign_process(child.as_raw_handle() as _);
                }
                let why = supervise_once(child, port);
                let uptime = started.elapsed();
                if uptime >= HEALTHY_AFTER {
                    backoff.reset(); // a tenu : la prochaine relance repart vite
                }
                let delay = backoff.next_delay();
                tracing::warn!(
                    "relais arrêté ({why}, après {}s) — relance dans {}s",
                    uptime.as_secs(),
                    delay.as_secs()
                );
                std::thread::sleep(delay);
            }
            Err(e) => {
                let delay = backoff.next_delay();
                tracing::error!(
                    "impossible de lancer le relais : {e} — nouvel essai dans {}s",
                    delay.as_secs()
                );
                std::thread::sleep(delay);
            }
        }
    }
}

/// Surveille un enfant jusqu'à son arrêt (ou jusqu'à ce qu'on le tue car figé). Rend la raison.
fn supervise_once(mut child: Child, port: u16) -> &'static str {
    let start = Instant::now();
    let mut strikes = 0u32;
    loop {
        match child.try_wait() {
            Ok(Some(_status)) => return "processus terminé",
            Ok(None) => {} // toujours vivant
            Err(_) => return "état du processus illisible",
        }
        // Sonde de vie (passé le délai de démarrage) : le port répond-il encore ?
        if start.elapsed() >= STARTUP_GRACE {
            if port_alive(port) {
                strikes = 0;
            } else {
                strikes += 1;
                if strikes >= UNHEALTHY_STRIKES {
                    let _ = child.kill();
                    let _ = child.wait();
                    return "figé (port muet)";
                }
            }
        }
        std::thread::sleep(TICK);
    }
}

/// Le relais accepte-t-il une connexion sur son port ? Signal de vie simple, sans dépendance.
fn port_alive(port: u16) -> bool {
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    TcpStream::connect_timeout(&addr, Duration::from_secs(2)).is_ok()
}

/// Lance le relais (`aery run`) en processus enfant — SANS fenêtre sur Windows.
fn spawn_relay(exe: &Path) -> std::io::Result<Child> {
    let mut cmd = Command::new(exe);
    cmd.arg("run");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Sans ce drapeau, un binaire console lancé depuis un parent sans console s'en ouvre une.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.spawn()
}

/// Crée un Job Object Windows qui termine ses processus quand son dernier handle se ferme (donc
/// quand le superviseur meurt). Best-effort : `None` si la création échoue.
#[cfg(windows)]
fn create_kill_on_close_job() -> Option<win32job::Job> {
    let job = win32job::Job::create().ok()?;
    let mut info = job.query_extended_limit_info().ok()?;
    info.limit_kill_on_job_close();
    job.set_extended_limit_info(&info).ok()?;
    Some(job)
}

/// Backoff exponentiel borné : 1s, 2s, 4s… plafonné à `BACKOFF_MAX`, remis à zéro après un run sain.
struct Backoff {
    current: Duration,
}

impl Backoff {
    fn new() -> Self {
        Self {
            current: BACKOFF_BASE,
        }
    }

    fn reset(&mut self) {
        self.current = BACKOFF_BASE;
    }

    /// Rend le délai courant, puis double (borné) pour la prochaine fois.
    fn next_delay(&mut self) -> Duration {
        let delay = self.current;
        self.current = (self.current * 2).min(BACKOFF_MAX);
        delay
    }
}

#[cfg(test)]
mod tests {
    use super::{Backoff, Duration};

    #[test]
    fn le_backoff_double_puis_plafonne_et_se_reinitialise() {
        let mut b = Backoff::new();
        assert_eq!(b.next_delay(), Duration::from_secs(1));
        assert_eq!(b.next_delay(), Duration::from_secs(2));
        assert_eq!(b.next_delay(), Duration::from_secs(4));
        assert_eq!(b.next_delay(), Duration::from_secs(8));
        assert_eq!(b.next_delay(), Duration::from_secs(16));
        assert_eq!(b.next_delay(), Duration::from_secs(30)); // 32 → plafonné à 30
        assert_eq!(b.next_delay(), Duration::from_secs(30)); // reste au plafond
        b.reset();
        assert_eq!(b.next_delay(), Duration::from_secs(1)); // reparti du début
    }
}
