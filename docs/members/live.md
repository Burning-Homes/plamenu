# Live broadcasting

Open **Video studio → Create live broadcast**. Choose the channel, title, description and post audience. Set a content warning when viewers should see it before playback.

## Watch link and announcement

The watch link is available as soon as you create the broadcast. Choose when a post appears on the channel and goes out to followers.

- **Publish a post now** announces the waiting page.
- **Publish when the stream starts** announces the first live session.
- **Watch link only** lets anyone you share the link with open the stream. The link also opens the replay if you save one.

A planned start appears in the broadcast calendar. The encoder starts the actual broadcast. Subscribe to the calendar to receive schedule changes through your calendar app.

## Broadcast dashboard

Open the broadcast from **Video studio**. The dashboard brings together the incoming video, signal, output bitrate, time on air, viewers and chat. **Preview quality** selects the version you monitor. **Output quality** sets the versions offered to viewers. Output bitrate comes from the latest completed video segment. A stalled signal means fresh segments have stopped arriving.

Under **What to share**, check **Screen**, **Camera**, and **Microphone** individually. For microphone only, leave just **Microphone** checked. **Device settings** lets you choose a particular camera or microphone, request sound from the shared screen, and set the size and corner of the camera overlay. Microphone-only streams show an audio level meter. Choose **Start preview**, grant access, then choose **Go live**. While live, choose another combination and select **Apply changes** to switch within the same broadcast. **Cancel preview** releases the devices. **Stop broadcasting** ends transmission. Browser broadcasting requires HTTPS and a supported capture format.

For an **external encoder**, copy the displayed server address and stream key to your encoder. The address reflects the ingest protocols the operator configured. Save the key when it is first displayed. Anyone with it can broadcast to this page. Rotate it from the dashboard when you need a replacement.

## Quality, recordings and clips

Use the encoder settings to pass through a compatible source. Select a maximum output quality to re-encode it. Additional qualities let the player switch as the viewer’s connection changes. Adjust these options while the broadcast is waiting.

Enable **Save replay** to keep the full broadcast. A reusable broadcast can publish a separate replay for each recorded session. With clips enabled, a signed-in viewer can save the latest 30 seconds. Clips remain available after the broadcast, including when full recording is off. The broadcaster can delete them from **Clips** on the dashboard.

## Watching and chat

Once video arrives, Plamenu captures a preview from the stream and shares it with followers, including PeerTube. It refreshes about every five minutes. The last frame remains on the broadcast page after you stop, even with recording turned off.

Theater mode widens the player on the current page. **Jump to live** returns from the rewind window to the live edge. The player shows concurrent viewers for a live stream and plays for a video. Use the scissors button to open a clip of the last 30 seconds in a new tab when the broadcaster allows clips. Remote counts depend on reports from the video’s home instance.

The broadcaster can enable or disable chat on the dashboard. To add a room to an on-demand video, open its sharing settings and turn chat on. Open chat settings for moderation, chat presentation, the standalone room and a transparent OBS overlay. A compatible remote room connects to the video’s home instance. Signed-in Plamenu and PeerTube viewers can use their home account. Guest access and Fediverse sign-in depend on the host’s settings.

See [peer-assisted playback and privacy](video.md#watch-privately) and [live recovery and storage](../operators/media.md).
