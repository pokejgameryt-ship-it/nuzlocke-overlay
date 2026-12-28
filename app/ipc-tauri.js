// Tauri 2 IPC adapter: exposes the SAME `window.api` surface that preload.js
// exposed in the Electron build, so app.js works unchanged.
(function () {
  if (!window.__TAURI__) {
    // Running under Electron: preload.js already defined window.api
    return;
  }
  const invoke = window.__TAURI__.core.invoke;
  const listen = window.__TAURI__.event.listen;

  function on(eventName, callback) {
    const unlistenPromise = listen(eventName, (event) => callback(event.payload));
    return () => {
      unlistenPromise.then((unlisten) => unlisten()).catch(() => {});
    };
  }

  window.api = {
    getBaseDir: () => invoke('get_base_dir'),
    getDotnetStatus: () => invoke('get_dotnet_status'),
    stopWatching: (projectId) => invoke('stop_watching', { projectId }),

    listProjects: () => invoke('list_projects'),
    getProject: (id) => invoke('get_project', { id }),
    createProject: (data) => invoke('create_project', { data }),
    updateProject: (id, data) => invoke('update_project', { id, data }),
    deleteProject: (id) => invoke('delete_project', { id }),

    getTeam: (projectId) => invoke('get_team', { projectId }),
    setManualTeam: (projectId, manualTeam) => invoke('set_manual_team', { projectId, manualTeam }),
    getSpeciesList: () => invoke('get_species_list'),
    getOverlayUrl: (projectId) => invoke('get_overlay_url', { projectId }),
    getPort: () => invoke('get_port'),

    getStyles: () => invoke('get_styles'),
    refreshStyles: () => invoke('refresh_styles'),
    resolveSprite: (stylePath, speciesId, options) => invoke('resolve_sprite', { stylePath, speciesId, options }),
    getPreviewSprite: (stylePath) => invoke('get_preview_sprite', { stylePath }),

    getGames: () => invoke('get_games'),
    getPresets: () => invoke('list_presets'),
    savePreset: (data) => invoke('save_preset', { data }),
    deletePreset: (presetId) => invoke('delete_preset', { presetId }),

    browseSaveFile: () => invoke('browse_save_file'),
    detectGame: (savePath) => invoke('detect_game', { savePath }),
    openExternal: (url) => invoke('open_external', { url }),

    getSystemFonts: () => invoke('get_system_fonts'),

    getConfig: () => invoke('get_config'),
    saveConfig: (config) => invoke('save_config', { config }),

    getSettings: () => invoke('get_settings'),
    saveSettings: (settings) => invoke('save_settings', { newSettings: settings }),
    getVersion: () => invoke('get_version'),
    openSettingsWindow: () => invoke('open_settings'),

    checkForUpdates: (includeBetas) => invoke('check_for_updates', { includeBetas }),
    skipVersion: (version) => invoke('skip_version', { version }),
    downloadUpdate: (releaseUrl) => invoke('download_update', { releaseUrl }),
    dismissChangelog: (version) => invoke('dismiss_changelog', { version }),

    hasRecursos: () => invoke('has_recursos'),
    checkRecursosStatus: () => invoke('check_recursos_status'),
    openRecursosFolder: () => invoke('open_recursos_folder'),
    downloadRecursos: () => invoke('download_recursos'),
    cancelDownload: () => invoke('cancel_download'),
    getDownloadStatus: () => invoke('get_download_status'),
    onDownloadProgress: (callback) => on('download-progress', callback),

    getLogInfo: () => invoke('get_log_info'),
    readLogFile: (filename) => invoke('read_log_file', { filename }),
    getRecentErrors: (lines) => invoke('get_recent_errors', { lines }),
    exportDiagnosticZip: () => invoke('export_diagnostic_zip'),

    onSettingsChanged: (callback) => on('settings-changed', callback),
    onTeamUpdated: (callback) =>
      on('team-updated', (payload) => callback(payload.projectId, payload.team, payload.error)),
    onStylesRefreshed: (callback) => on('styles-refreshed', callback),

    getFakemonList: () => invoke('get_fakemon_list'),
    getFakemonSprite: (fakemonId) => invoke('get_fakemon_sprite', { fakemonId }),
    importFakemon: () => invoke('import_fakemon'),
    createFakemonEntry: (filename, idLabel, nextNum, name) =>
      invoke('create_fakemon_entry', { filename, idLabel, nextNum, name }),
    deleteFakemon: (fakemonId) => invoke('delete_fakemon', { fakemonId }),
    editFakemon: (fakemonId, newName, newSpritePath) =>
      invoke('edit_fakemon', { fakemonId, newName, newSpriteFile: newSpritePath }),
    selectFakemonSprite: () => invoke('select_fakemon_sprite'),
  };
})();
