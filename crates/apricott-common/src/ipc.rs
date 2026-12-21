use serde::{Deserialize, Serialize};

/// Commands sent from the GUI client to the service.
#[derive(Serialize, Deserialize, Debug)]
pub enum ClientMessage {
    AddModule { type_name: String },
    RemoveModule { module_id: u64 },
    Connect { from_jack: u64, to_jack: u64, color_index: usize },
    Disconnect { cable_id: u64 },
    MoveModule { from_slot: usize, to_slot: usize },
    SetDeviceName { module_id: u64, device_name: String },
    SetParameter { module_id: u64, param_index: u32, value: f32 },
    SaveProfile { name: String },
    LoadProfile { name: String },
    NewRack { cols: usize, rows: usize },
    ListProfiles,
    ListDevices,
    Ping,
    // uid-addressed: the gui and service keep separate id tables, so modules go by uid
    // and jacks by (uid, jack_id_num). anything the service can't apply gets a FullState back.
    AddModuleAt { uid: u64, type_name: String, pos: [i32; 2] },
    RemoveModuleAt { uid: u64 },
    MoveModuleTo { uid: u64, pos: [i32; 2] },
    /// Move several modules at once (a selection), checked as one change.
    MoveModules { moves: Vec<(u64, [i32; 2])> },
    /// Move modules and their carried decor together.
    MoveCanvas { moves: Vec<(u64, [i32; 2])>, decor: String },
    ConnectAt { from: (u64, u8), to: (u64, u8), color_index: usize },
    DisconnectAt { from: (u64, u8), to: (u64, u8) },
    SetDeviceAt {
        uid: u64,
        device_name: String,
        /// Friendly app name to remember for App modules (may be empty).
        #[serde(default)]
        device_label: String,
    },
    /// Choose the port on a Hardware Input's card ("" = automatic).
    SetDevicePort { uid: u64, port: String },
    /// Click a switch: hold sends on=true on press, false on release; toggle sends on=true.
    SetSwitch { uid: u64, on: bool },
    /// Change a cable's colour (addressed by its two jacks).
    SetCableColor { from: (u64, u8), to: (u64, u8), color_index: usize },
    /// Ask for a FullState (e.g. after the GUI suspects it is out of step).
    GetState,
    /// Undo / redo the last canvas edit (Ctrl+Z / Ctrl+Y).
    Undo,
    Redo,
    /// GUI-owned canvas decor JSON; the service stores it and never reads it.
    SetDecor { json: String },
}

/// Events sent from the service to the GUI client.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum ServerMessage {
    /// Complete state snapshot, sent on initial connection.
    FullState {
        rack_cols: usize,
        rack_rows: usize,
        modules: Vec<IpcModule>,
        cables: Vec<IpcCable>,
        profile_name: String,
        playback_devices: Vec<(String, String)>,
        capture_devices: Vec<(String, String)>,
        /// Canvas decor JSON (see ClientMessage::SetDecor).
        #[serde(default)]
        decor: String,
    },
    ModuleAdded { module: IpcModule },
    ModuleRemoved { module_id: u64 },
    CableConnected { cable: IpcCable },
    CableDisconnected { cable_id: u64 },
    ModuleMoved {
        module_id: u64,
        new_slot: usize,
        displaced_module_id: Option<u64>,
        displaced_slot: Option<usize>,
    },
    DeviceLists {
        playback: Vec<(String, String)>,
        capture: Vec<(String, String)>,
    },
    Levels { module_id: u64, peaks: [f32; 2] },
    ProfileList { names: Vec<String> },
    /// Apps playing or recording: (matcher, label).
    AppList { apps: Vec<(String, String)> },
    /// Modules whose device or app is missing right now, by uid. Replaces the list.
    OfflineModules { uids: Vec<u64> },
    /// Switch modules that are currently on / in state B (by uid).
    SwitchStates { on: Vec<u64> },
    /// Routing notices for the GUI. Replaces the list; empty = all clear.
    RoutingNotices { lines: Vec<String> },
    ProfileLoaded { name: String, missing_modules: Vec<String> },
    /// What wired DATA outputs publish now: ((uid, jack), properties). Replaces the set.
    DataProps { entries: Vec<((u64, u8), Vec<crate::data::Prop>)> },
    /// Stream Decks plugged in: (serial, label, model). Replaces the list.
    DeckList { decks: Vec<(String, String, crate::deck::DeckModel)> },
    /// A module's settings changed in the service, e.g. a control signal moved a slider.
    DeviceChanged { uid: u64, device_name: String },
    /// Capture devices' ports (only cards with any). Replaces the list.
    InputPorts { devices: Vec<DevicePorts> },
    Error { message: String },
    Pong,
}

/// Serializable module for IPC transport.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct IpcModule {
    pub module_id: u64,
    #[serde(default)]
    pub uid: u64,
    #[serde(default)]
    pub pos: [i32; 2],
    pub type_name: String,
    pub slot_index: usize,
    pub jacks: Vec<IpcJack>,
    pub audio_kind: String,
    pub device_name: String,
    #[serde(default)]
    pub device_label: String,
    #[serde(default)]
    pub device_port: String,
    pub params: Vec<f32>,
}

/// A capture device's ports and the active one.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct DevicePorts {
    /// node.name
    pub device: String,
    pub ports: Vec<PortInfo>,
    /// Name of the active port.
    pub active: Option<String>,
}

/// One port of a capture device.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct PortInfo {
    /// Route name, e.g. "analog-input-linein".
    pub name: String,
    pub description: String,
    /// Plugged in, when the card can tell.
    pub available: Option<bool>,
}

/// Serializable jack for IPC transport.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct IpcJack {
    pub jack_id: u64,
    pub kind: String,
    pub label: String,
    pub offset: [f32; 2],
    pub jack_id_num: u8,
    pub jack_style: u8,
    #[serde(default)]
    pub signal: crate::jack::SignalKind,
}

/// Serializable cable for IPC transport.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct IpcCable {
    pub cable_id: u64,
    pub from_jack: u64,
    pub to_jack: u64,
    pub color_index: usize,
}
