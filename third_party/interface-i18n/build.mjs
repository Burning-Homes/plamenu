// Development-only. The deployed server embeds the generated files.
import {build} from "esbuild";
import {readFile, writeFile, copyFile} from "node:fs/promises";
import {fileURLToPath} from "node:url";
const here = new URL("./", import.meta.url);
const assets = new URL("../../crates/server/src/web/assets/", here);
const deps = new URL("node_modules/", here);
const json = async url => JSON.parse(await readFile(url, "utf8"));
await build({entryPoints:[fileURLToPath(new URL("runtime.js",here))], bundle:true,
  minify:true, format:"iife", outfile:fileURLToPath(new URL("fluent-runtime.min.js",assets))});
const groups = await json(new URL("ru-emoji-groups.json",here));
const annotations = {};
for (const [pkg, directory] of [["cldr-annotations-full","annotations"], ["cldr-annotations-derived-full","annotationsDerived"]]) {
  const data = await json(new URL(pkg+"/"+directory+"/ru/annotations.json",deps));
  Object.assign(annotations,data[directory].annotations);
}
const catalog = await json(new URL("emoji-17.0.json",assets));
function groupName(source) {
  if (!Object.hasOwn(groups, source)) throw Error("Missing Russian emoji group: "+source);
  return groups[source];
}
for (const group of catalog.groups) {
  group.name = groupName(group.name);
  for (const subgroup of group.subgroups) {
    subgroup.name = groupName(subgroup.name);
    for (const pair of subgroup.emoji) {
      const label = annotations[pair[0].replaceAll("\uFE0F","")]?.tts?.[0];
      if (!label) throw Error("Missing Russian CLDR annotation for "+pair[0]);
      pair[1] = label;
    }
  }
}
await writeFile(new URL("emoji-17.0-ru.json",assets),JSON.stringify(catalog)+"\n");
for (const [src,dst] of [["emoji-picker-element/i18n/ru_RU.js","ru.js"],["emoji-picker-element-data/ru/cldr/data.json","data-ru.json"]]) {
  await copyFile(new URL(src,deps),new URL("chat/images/emoji-picker/"+dst,assets));
}
