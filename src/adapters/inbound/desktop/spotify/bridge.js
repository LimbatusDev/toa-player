// Only the official SDK handles audio. Toa owns ordering, including repeat
// and shuffle, so each play request is for one connected-library item.
(() => {
    const send = (event, data = {}) => window.ipc.postMessage(JSON.stringify({ event, ...data }));
    let player, device, active, pending;
    let checking = false;
    let callbacks = [];
    function access() {
        return new Promise(resolve => {
            callbacks.push(resolve);
            if (callbacks.length === 1) send("token");
        });
    }
    function failure(reason) {
        clearTimeout(startup);
        device = active = pending = null;
        if (player) player.disconnect();
        send("failure", { reason });
    }
    const startup = setTimeout(() => failure("timeout"), 30000);
    window.onSpotifyWebPlaybackSDKReady = () => {
        player = new Spotify.Player({
            name: "Toa", volume: 0,
            getOAuthToken: callback => access().then(callback)
        });
        for (const name of ["initialization_error", "authentication_error", "account_error", "autoplay_failed", "not_ready"]) {
            player.addListener(name, () => failure(name));
        }
        player.addListener("playback_error", () => {
            if (pending) reject(pending.id);
            else failure("playback_error");
        });
        player.addListener("ready", ({device_id}) => {
            clearTimeout(startup);
            device = device_id;
            send("ready");
        });
        player.addListener("player_state_changed", update);
        player.connect().then(ok => { if (!ok) failure("not_ready"); })
            .catch(() => failure("not_ready"));
    };
    function reject(id) {
        if (pending?.id !== id) return;
        pending = null;
        send("rejected", { id });
    }
    function update(state) {
        if (!state || state.loading) return;
        const uri = state.track_window?.current_track?.uri;
        const position = Math.max(0, Math.round(state.position));
        if (pending) {
            // The Web API may accept a request before the device can play it.
            if (!pending.accepted || uri !== pending.uri || state.paused) return;
            active = pending;
            pending = null;
            send("started", { id: active.id, position });
        }
        if (!active || uri !== active.uri) {
            if (!state.paused) player.pause().catch(() => failure("playback_error"));
            if (active) {
                if (active.position >= active.duration - 2000) finish();
                else failure("not_ready");
            }
            return;
        }
        if (state.paused && !active.pausing &&
            (position >= state.duration - 250 ||
             (position === 0 && active.position >= state.duration - 2000))) {
            finish();
            return;
        }
        active.position = position;
        active.duration = state.duration;
        send("state", { id: active.id, position, paused: state.paused });
    }
    function finish() {
        send("ended", { id: active.id });
        active = null;
    }
    async function refresh() {
        if (checking || (!active && !pending)) return;
        checking = true;
        try {
            const current = await player.getCurrentState();
            if (current) update(current);
            else if (active && !pending) failure("not_ready");
        } catch { failure("not_ready"); }
        finally { checking = false; }
    }
    setInterval(refresh, 500);
    async function play({id, item, position}) {
        pending = {id, uri: "spotify:track:" + item, position};
        if (!device) return reject(id);
        try {
            if (!active) await player.setVolume(0);
            const token = await access();
            if (pending?.id !== id) return;
            const response = await fetch("https://api.spotify.com/v1/me/player/play?device_id=" + encodeURIComponent(device), {
                method: "PUT",
                redirect: "error",
                headers: { Authorization: "Bearer " + token, "Content-Type": "application/json" },
                body: JSON.stringify({ uris: [pending.uri], position_ms: position }),
            });
            if (pending?.id !== id) return;
            if (!response.ok) return reject(id);
            pending.accepted = true;
            await refresh();
        } catch { reject(id); }
    }
    window.toa = async message => {
        try {
            switch (message.action) {
                case "token":
                    callbacks.splice(0).forEach(resolve => resolve(message.token));
                    break;
                case "play": await play(message); break;
                case "volume": await player.setVolume(message.volume); break;
                case "pause":
                    if (!active) break;
                    active.pausing = message.paused;
                    if (message.paused) await player.pause();
                    else await player.resume();
                    await refresh();
                    break;
                case "seek":
                    if (active) {
                        active.position = message.position;
                        await player.seek(message.position);
                        await refresh();
                    }
                    break;
                case "stop":
                    pending = active = null;
                    await player.setVolume(0);
                    await player.pause();
                    send("stopped", { id: message.id });
                    break;
            }
        } catch { failure("playback_error"); }
    };
})();
