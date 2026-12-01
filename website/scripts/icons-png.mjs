import sharp from 'sharp'; import fs from 'node:fs';
const pub=process.argv[2]+'/website/public';
const r=(svg,size,out,opt={})=>sharp(fs.readFileSync(svg),{density:Math.min(1200,Math.max(72,Math.ceil(144*size/(svg.includes("favicon")?64:512))))}).resize(size,opt.h||size).png().toFile(out);
for (const s of [16,32,48]) await r(pub+'/favicon.svg',s,`${pub}/favicon-${s}.png`);
for (const s of [192,512]) await r(pub+'/logo.svg',s,`${pub}/icon-${s}.png`);
await r(pub+'/logo-maskable.svg',512,pub+'/icon-maskable-512.png');
await r(pub+'/logo-maskable.svg',180,pub+'/apple-touch-icon.png');
await sharp(fs.readFileSync(pub+'/og.svg'),{density:144}).resize(1200,630).png().toFile(pub+'/og.png');
// favicon.ico with PNG-encoded 16/32/48 entries
const imgs=[16,32,48].map(s=>[s,fs.readFileSync(`${pub}/favicon-${s}.png`)]);
const head=Buffer.alloc(6); head.writeUInt16LE(0,0); head.writeUInt16LE(1,2); head.writeUInt16LE(imgs.length,4);
let off=6+16*imgs.length; const dir=[];
for (const [s,b] of imgs){const e=Buffer.alloc(16); e[0]=s; e[1]=s; e.writeUInt16LE(1,4); e.writeUInt16LE(32,6); e.writeUInt32LE(b.length,8); e.writeUInt32LE(off,12); off+=b.length; dir.push(e);}
fs.writeFileSync(pub+'/favicon.ico',Buffer.concat([head,...dir,...imgs.map(i=>i[1])]));
fs.unlinkSync(pub+'/favicon-16.png'); fs.unlinkSync(pub+'/favicon-48.png');
