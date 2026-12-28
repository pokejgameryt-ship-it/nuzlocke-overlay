//! SSE hub: per-project broadcast channels used by the overlay server.

use std::collections::HashMap;
use std::sync::Mutex;
use tokio::sync::broadcast;

#[derive(Clone, Debug)]
pub enum SseMsg {
    /// `data: {"team":[...]}`
    Team(String),
    /// `event: config-updated\ndata: {...}`
    ConfigUpdated(String),
}

pub struct SseHub {
    channels: Mutex<HashMap<String, broadcast::Sender<SseMsg>>>,
    capacity: usize,
}

impl SseHub {
    pub fn new() -> Self {
        SseHub {
            channels: Mutex::new(HashMap::new()),
            capacity: 64,
        }
    }

    pub fn subscribe(&self, project_id: &str) -> broadcast::Receiver<SseMsg> {
        let mut map = self.channels.lock().unwrap();
        let tx = map
            .entry(project_id.to_string())
            .or_insert_with(|| broadcast::channel(self.capacity).0);
        tx.subscribe()
    }

    pub fn send_team_json(&self, project_id: &str, team_json: &str) {
        let map = self.channels.lock().unwrap();
        if let Some(tx) = map.get(project_id) {
            let _ = tx.send(SseMsg::Team(team_json.to_string()));
        }
    }

    pub fn send_config_updated(&self, project_id: &str, project_json: &str) {
        let map = self.channels.lock().unwrap();
        if let Some(tx) = map.get(project_id) {
            let _ = tx.send(SseMsg::ConfigUpdated(project_json.to_string()));
        }
    }

    pub fn subscriber_count(&self, project_id: &str) -> usize {
        let map = self.channels.lock().unwrap();
        map.get(project_id).map(|tx| tx.receiver_count()).unwrap_or(0)
    }

    pub fn remove_project(&self, project_id: &str) {
        self.channels.lock().unwrap().remove(project_id);
    }
}

impl Default for SseHub {
    fn default() -> Self {
        Self::new()
    }
}
