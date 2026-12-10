#!/usr/bin/env node
// Compatibility projection for historical workflows and the Agent CI observer.
// All Gate applicability comes from the catalog and the shared impact analyzer.
import fs from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {readCatalog,readSuite} from '../../gates/lib/catalog.mjs';
import {selectImpact} from '../../gates/lib/impact.mjs';
import {producerScope,qualityFlags} from './quality-producers.mjs';

const root = fileURLToPath(new URL('../../',import.meta.url));
export const qualityProfiles = ['quality-rust','quality-tooling','quality-web-ci',
  'quality-workflow-ci','quality-instruction-ci','quality-native'];

let cachedGates;
export function selectQualityFamilies(paths) {
  if (!cachedGates) {
    const ids = new Set(qualityProfiles.flatMap(s=>readSuite(root,s)));
    cachedGates = readCatalog(root).gates.filter(g=>ids.has(g.id));
  }
  let gates;
  try { gates = selectImpact(cachedGates,paths,{emptyIntegration:true}); }
  catch { paths = null; gates = selectImpact(cachedGates,null); }
  const {flags} = producerScope(paths,true);
  return {...qualityFlags(gates,flags),applicability:paths?.length ? 'scoped':'unknown'};
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    const raw = new TextDecoder('utf-8',{fatal:true,ignoreBOM:true}).decode(fs.readFileSync(process.argv[2]));
    if (raw && !raw.endsWith('\0')) throw Error('Incomplete changed paths');
    const flags = selectQualityFamilies(raw ? raw.slice(0,-1).split('\0') : []);
    fs.appendFileSync(process.env.GITHUB_OUTPUT,Object.entries(flags).map(([k,v])=>k+'='+v+'\n').join(''));
    console.log('Quality applicability: '+JSON.stringify(flags));
  } catch (error) { console.error(error.message); process.exitCode=2; }
}
