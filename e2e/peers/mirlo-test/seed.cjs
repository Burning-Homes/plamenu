// Run inside the pinned Mirlo API image, against its disposable database.
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const prisma = require("@mirlo/prisma").default;
const { uploadAudioHlsFile, uploadStoredImage } = require("./dist/utils/storage");

async function seed() {
  const user = await prisma.user.upsert({
    where: { email: "artist@mirlo.localhost" },
    create: { email: "artist@mirlo.localhost", canCreateArtists: true },
    update: { canCreateArtists: true },
  });
  const profile = await prisma.profile.upsert({
    where: { apIdentifier: "artists/tones" },
    create: {
      apIdentifier: "artists/tones", urlSlug: "tones", name: "Test Tones",
      userId: user.id, activityPub: true, federatedStreaming: true,
    },
    update: {},
  });
  const cover = await prisma.image.upsert({
    where: { id: "d110318a-c8ea-4f75-b33a-e47050bf642f" },
    create: {
      id: "d110318a-c8ea-4f75-b33a-e47050bf642f", dimensions: "square", url: ["tones-x600"],
    },
    update: {},
  });
  const art = execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i",
    "gradients=size=600x600:c0=0x15244e:c1=0xf79475:x0=30:y0=50:x1=520:y1=550",
    "-frames:v", "1", "-c:v", "libwebp", "-f", "webp", "pipe:1"]);
  await uploadStoredImage(cover, "tones-x600.webp", art, "image/webp");
  await prisma.trackGroup.upsert({
    where: { id: 19 },
    create: {
      id: 19, title: "Intervals", urlSlug: "intervals", profileId: profile.id,
      publishedAt: new Date(), releaseDate: new Date(), minPrice: 0, coverImageId: cover.id,
    },
    update: { coverImageId: cover.id },
  });
  for (const [order, title, frequency] of [[1, "Concert A", 440], [2, "Private", 500], [3, "Perfect Fifth", 660]]) {
    const id = 128 + order;
    const track = await prisma.track.upsert({
      where: { id },
      create: {
        id, title, order, trackGroupId: 19, isPreview: order !== 2,
        audio: { create: { duration: 12, uploadState: "SUCCESS", url: `/v1/tracks/${id}/stream/playlist.m3u8` } },
      },
      update: { title },
      include: { audio: true },
    });
    const cwd = fs.mkdtempSync("/tmp/tones-");
    try {
      execFileSync("ffmpeg", ["-v", "error", "-f", "lavfi", "-i", `sine=frequency=${frequency}:duration=12`,
        "-ac", "2", "-ar", "48000", "-c:a", "libmp3lame", "-b:a", "320k", "-f", "hls",
        "-hls_time", "10", "-hls_segment_filename", "segment-%03d.ts", "playlist.m3u8"], { cwd });
      for (const file of fs.readdirSync(cwd)) {
        await uploadAudioHlsFile(track.audio.id, file, fs.createReadStream(`${cwd}/${file}`));
      }
    } finally {
      fs.rmSync(cwd, { recursive: true });
    }
  }
}
seed().then(() => process.exit(0), error => { console.error(error); process.exit(1); });
