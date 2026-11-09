import assert from 'node:assert/strict';
import {test} from 'node:test';
import {readFileSync} from 'node:fs';
import {createRequire} from 'node:module';
import {runInNewContext} from 'node:vm';

const require=createRequire(import.meta.url);
const Hls=require('../crates/server/src/web/assets/hls.min.js');
const source=readFileSync(new URL('../crates/server/src/web/assets/app.js',import.meta.url),'utf8');
const start=source.indexOf('const hlsConfig = live');
const end=source.indexOf('// The peer module',start);
assert.ok(start>=0&&end>start);
function liveConfig(remote = false) {
  return runInNewContext(`${source.slice(start, end)};hlsConfig`, {
    live: true,
    video: { hasAttribute: name => remote && name === 'data-remote-live' },
  });
}

function synchronize(ranges, { current = 69, sync = 72, start = 48, edge = 76,
  targetduration = 2, config = liveConfig(), rewound = false } = {}) {
  const player=new Hls({...config,autoStartLoad:false,enableWorker:false});
  if (rewound) player.config.liveMaxLatencyDuration = Infinity;
  const controller=player.streamController,original=controller.hls;
  const media={currentTime:current,duration:200,readyState:4,
    buffered:{length:ranges.length,start:n=>ranges[n][0],end:n=>ranges[n][1]}};
  try {
    controller.hls={liveSyncPosition:sync,hasEnoughToStart:true};controller.media=media;controller._hasEnoughToStart=true;
    controller.synchronizeToLiveEdge({fragmentStart:start,edge,targetduration});
    return media.currentTime;
  } finally {controller.media=null;controller.hls=original;player.destroy();}
}

test('healthy native playback keeps its position through ordinary segment jitter', () => {
  assert.equal(synchronize([[48, 76]]), 69);
});

test('native streams recover to a buffered target after excessive lag', () => {
  assert.equal(synchronize([[48, 72]], {current: 62}), 62);
  assert.equal(synchronize([[48, 76]], {current: 62}), 72);
  assert.equal(synchronize([[48, 72], [100, 104]], {sync: 100, start: 100, edge: 108}), 100);
});

test('native recovery scales with segment duration and respects a DVR rewind', () => {
  const config = liveConfig();
  assert.equal(config.liveSyncDurationCount, 3);
  assert.equal(synchronize([[48, 76]], {current: 62, targetduration: 4}), 62);
  assert.equal(synchronize([[48, 76]], {current: 62, rewound: true}), 62);
});

test('imported broadcasts retain their seconds-based target for four-second segments', () => {
  const config = liveConfig(true);
  assert.equal(config.liveSyncDuration, 4);
  assert.equal(synchronize([[48, 72]], {config, targetduration: 4}), 69);
  assert.equal(synchronize([[48, 76]], {config, targetduration: 4}), 72);
});
