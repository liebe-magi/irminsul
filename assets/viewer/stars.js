const byId = id => document.getElementById(id);
const tau = Math.PI * 2;
const atlas = byId('atlas');
const reducedMotion = matchMedia('(prefers-reduced-motion: reduce)');
if (location.pathname.startsWith('/ley/')) {
    // A restored snapshot must not flash previously authorized shared data.
    const hide = () => { document.body.hidden = true; };
    window.addEventListener('pagehide', hide);
    document.addEventListener('visibilitychange', () => {
        if (document.hidden) hide();
        else if (document.body.hidden) location.reload();
    });
}
fetch('/ley/status', {cache:'no-store'}).then(r => r.json()).then(status => {
    if (!status.enabled) return;
    const link = document.createElement('a');
    link.href = '/ley';
    link.textContent = status.pending ? '地脈 · ' + status.pending : '地脈';
    link.title = '地脈と意思決定の見直し';
    document.querySelector('nav').append(link);
}).catch(() => {});
window.addEventListener('pageshow', event => {
    if (event.persisted) location.reload();
});

function randomSequence() {
    let seed = 736721;
    return () => {
        seed = Math.imul(seed, 1664525) + 1013904223 | 0;
        return (seed >>> 0) / 4294967296;
    };
}

function fit(canvas) {
    const ratio = Math.min(devicePixelRatio, 2);
    canvas.width = canvas.clientWidth * ratio;
    canvas.height = canvas.clientHeight * ratio;
    const ctx = canvas.getContext('2d');
    ctx.scale(ratio, ratio);
    return ctx;
}

function ring(ctx, x, y, radius, color) {
    ctx.beginPath();
    ctx.arc(x, y, radius, 0, tau);
    ctx.strokeStyle = color;
    ctx.stroke();
}

function star(ctx, x, y, radius, color, points = 4) {
    ctx.beginPath();
    for (let i = 0; i < points * 2; i++) {
        const angle = i * Math.PI / points - Math.PI / 2;
        const length = i % 2 ? radius * .28 : radius;
        ctx.lineTo(x + Math.cos(angle) * length, y + Math.sin(angle) * length);
    }
    ctx.closePath();
    ctx.fillStyle = color;
    ctx.fill();
}

// Generate the nebula once per viewport, independently of the interactive layer.
function sky() {
    const surface = byId('firmament');
    const ctx = fit(surface);
    const width = surface.clientWidth, height = surface.clientHeight;
    const random = randomSequence();
    const cloud = document.createElement('canvas');
    cloud.width = Math.min(750, Math.ceil(width / 2));
    cloud.height = Math.min(650, Math.ceil(height / 2));
    const haze = cloud.getContext('2d');
    const pixels = haze.createImageData(cloud.width, cloud.height);
    const noise = Float32Array.from({length: 65536}, random);
    function sample(x, y) {
        const left = Math.floor(x), top = Math.floor(y);
        const mix = (a, b, t) => a + (b - a) * t * t * (3 - 2 * t);
        const row = offset => mix(noise[offset & 65535], noise[(offset + 1) & 65535], x - left);
        return mix(row(top * 256 + left), row((top + 1) * 256 + left), y - top);
    }
    for (let y = 0; y < cloud.height; y++) {
        for (let x = 0; x < cloud.width; x++) {
            const u = x / cloud.width, v = y / cloud.height;
            let density = 0;
            for (let scale = 1; scale <= 64; scale *= 2) {
                density += (sample(4 * u * scale, 5 * v * scale) - .5) / scale ** .72;
            }
            const band = v + .65 * u - .98 + density * .34;
            const light = Math.exp(-band * band * 17) * (.48 + density) ** 2;
            const glow = Math.max(0, .55 + density) * Math.sin(v * Math.PI);
            const offset = (y * cloud.width + x) * 4;
            pixels.data[offset] = 5 + glow * 13 + light * (61 - u * 50);
            pixels.data[offset+1] = 13 + glow * 22 + light * (36 + u * 47);
            pixels.data[offset+2] = 34 + glow * 46 + light * 99;
            pixels.data[offset+3] = 255;
        }
    }
    haze.putImageData(pixels, 0, 0);
    ctx.drawImage(cloud, 0, 0, width, height);
    for (let i = 0; i < width * height / 270; i++) {
        const x = width * random(), y = height * random();
        ctx.globalAlpha = .16 + random() * .68;
        if (i % 59 === 0) {
            star(ctx, x, y, 1 + 3 * random(), '#ffe8b6');
        } else {
            ctx.fillStyle = '#d4efff';
            const size = .4 + random() ** 4 * 1.3;
            ctx.fillRect(x, y, size, size);
        }
    }
    ctx.globalAlpha = 1;
    if (!atlas) return;
    const radius = Math.min(width * .45, height * .43);
    ctx.translate(width / 2, height * .55);
    ctx.lineWidth = .7;
    for (const r of [.67, 1, 1.025, 1.28]) ring(ctx, 0, 0, r * radius, '#c6dfff24');
    for (let i = 0; i < 144; i++) {
        ctx.rotate(tau / 144);
        ctx.fillStyle = '#f6db9650';
        ctx.fillRect(-.5, radius, 1, i % 6 ? 3 : 9);
        if (i % 36 === 0) star(ctx, 0, radius, 9, '#ebd29c');
    }
}

sky();
let resizeTimer;
window.addEventListener('resize', () => {
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(sky, 180);
});

for (const index of document.querySelectorAll('details.index')) index.open = innerWidth > 720;
if (atlas && byId('directory')) explore(JSON.parse(atlas.dataset.map));

// Stable spiral seed. Relax nearby stars and shorten connected paths once on load.
function layout(nodes, edges, focus) {
    const ordered = [...nodes].sort((a, b) => b.links.length - a.links.length);
    if (focus) ordered.unshift(...ordered.splice(ordered.indexOf(focus), 1));
    ordered.forEach((node, i) => {
        const angle = i * 2.4 + .7;
        node.x = Math.cos(angle) * Math.sqrt(i);
        node.y = Math.sin(angle) * Math.sqrt(i);
    });
    const iterations = Math.min(80, Math.floor(180000 / (nodes.length + edges.length)));
    for (let pass = 0; pass < iterations; pass++) {
        const cells = new Map();
        for (const [a,b] of edges) {
            const pull = .045 / Math.max(1, Math.sqrt(a.links.length + b.links.length));
            const dx = (b.x - a.x) * pull, dy = (b.y - a.y) * pull;
            a.x += dx; a.y += dy;
            b.x -= dx; b.y -= dy;
        }
        for (const node of ordered) {
            const x = Math.floor(node.x / 1.6), y = Math.floor(node.y / 1.6);
            for (let i = x - 1; i <= x + 1; i++) {
                for (let j = y - 1; j <= y + 1; j++) {
                    for (const other of cells.get(i + ':' + j) || []) {
                        const dx = node.x - other.x, dy = node.y - other.y;
                        const distance = Math.hypot(dx, dy) || .001;
                        if (distance > 1.6) continue;
                        const push = .32 * (1.6 / distance - 1);
                        node.x += dx * push; node.y += dy * push;
                        other.x -= dx * push; other.y -= dy * push;
                    }
                }
            }
            const key = x + ':' + y;
            if (!cells.has(key)) cells.set(key, []);
            cells.get(key).push(node);
        }
        if (focus) focus.x = focus.y = 0;
    }
}

function explore(data) {
    const canvas = byId('chart');
    const panel = byId('panel'), info = byId('info');
    const kinds = {page:'Wiki ページ', entity:'対象', section:'節', record:'記録', ley:'地脈'};
    const colors = {page:'#ffdc91', entity:'#82eaff', section:'#8ef8c4', record:'#dbacff', ley:'#ffad98'};
    const nodes = Object.entries(data.nodes).map(([id,n]) => Object.assign(n,{id,links:[]}));
    const edges = [];
    for (const [from,to,label] of data.edges) {
        const a = data.nodes[from], b = data.nodes[to];
        if (!a || !b) continue;
        a.links.push([b, '→ ' + label]);
        b.links.push([a, '← ' + label]);
        edges.push([a,b,label]);
    }
    const focus = data.nodes[atlas.dataset.focus];
    layout(nodes, edges, focus);
    let ctx, width, height, scaleX, scaleY;
    let selected = focus, hover, hits = [], lines = [];
    let view = history.state?.view || {x:0,y:0,k:1};
    const zoomMax = Math.max(12, Math.sqrt(nodes.length) * 3);
    let frame, flight;
    function travel(x, y) {
        flight = reducedMotion.matches ? null : {from:view, start:performance.now()};
        view = {...view,x,y};
        refresh();
    }
    function refresh() {
        if (!frame) frame = requestAnimationFrame(draw);
    }
    function size() {
        ctx = fit(canvas);
        width = canvas.clientWidth;
        height = canvas.clientHeight;
        const extent = axis => nodes.reduce((max,n) => Math.max(max, Math.abs(n[axis])), 1.9);
        scaleX = width * .38 / extent('x');
        scaleY = Math.max(40, (height - 260) * .46) / extent('y');
        refresh();
    }
    new ResizeObserver(size).observe(canvas);
    const centerY = () => height / 2 + 36;
    function draw(time) {
        frame = null;
        let camera = view;
        let progress = 1;
        if (flight) {
            progress = Math.min(1,Math.max(0,(time-flight.start)/460));
            const ease = (1-progress)**3;
            camera = {x:view.x+(flight.from.x-view.x)*ease,y:view.y+(flight.from.y-view.y)*ease};
            if (progress < 1) refresh();
            else flight = null;
        }
        ctx.clearRect(0,0,width,height);
        const pick = hover || selected;
        const near = new Set(pick?.links.map(([other]) => other));
        const clusters = new Map();
        const representatives = new Map();
        const visible = [];
        hits = [];
        lines = [];
        for (const n of nodes) {
            n.px = (n.x * scaleX - camera.x) * view.k + width / 2;
            n.py = (n.y * scaleY - camera.y) * view.k + centerY();
            if (n.px < -20 || n.py < -20 || n.px > width + 20 || n.py > height + 20) continue;
            const cell = Math.floor(n.px / 52) + ':' + Math.floor(n.py / 52);
            if (n === pick || n === focus || view.k >= zoomMax) {
                visible.push(n);
            } else {
                if (!clusters.has(cell)) clusters.set(cell, []);
                clusters.get(cell).push(n);
            }
        }
        for (const group of clusters.values()) {
            if (group.length === 1) visible.push(group[0]);
            else {
                const mean = field => group.reduce((sum,n) => sum + n[field],0) / group.length;
                const cluster = {px:mean('px'),py:mean('py'),group};
                hits.push(cluster);
                for (const n of group) representatives.set(n,cluster);
            }
        }
        const shown = new Set(visible);
        const dense = edges.length > visible.length * 4;
        const bundles = new Map();
        for (const [a,b,label] of edges) {
            if (representatives.has(a) || representatives.has(b)) {
                const start = representatives.get(a) || a;
                const end = representatives.get(b) || b;
                if (start === end || (!start.group && !shown.has(start)) || (!end.group && !shown.has(end))) continue;
                if (!bundles.has(start)) bundles.set(start,new Set());
                bundles.get(start).add(end);
                continue;
            }
            if (!shown.has(a) || !shown.has(b)) continue;
            const active = pick === a || pick === b;
            if (dense && !active) continue;
            lines.push([a,b,label]);
            ctx.beginPath();
            ctx.moveTo(a.px,a.py);
            ctx.lineTo(b.px,b.py);
            ctx.strokeStyle = active ? '#ffebbaef' : (pick ? '#a2cbff35' : '#aedcfd8a');
            ctx.lineWidth = active ? 1.6 : 1;
            ctx.setLineDash(label === '根拠で言及' || label === '間接引用' ? [4,5] : []);
            ctx.stroke();
            if (active && Math.hypot(b.px-a.px,b.py-a.py)>85) {
                ctx.save();
                ctx.translate((a.px+b.px)/2,(a.py+b.py)/2);
                ctx.rotate(Math.atan2(b.py-a.py,b.px-a.px));
                ctx.beginPath();
                ctx.moveTo(-4,-4);
                ctx.lineTo(4,0);
                ctx.lineTo(-4,4);
                ctx.fillStyle = '#ffebba';
                ctx.fill();
                ctx.restore();
            }
            if (active && progress < 1) {
                const t = pick === a ? progress : 1-progress;
                star(ctx,a.px+(b.px-a.px)*t,a.py+(b.py-a.py)*t,5,'#fff7cd');
            }
        }
        ctx.setLineDash([]);
        ctx.lineWidth = 1;
        for (const [start,ends] of bundles) {
            ctx.beginPath();
            for (const end of ends) {
                ctx.moveTo(start.px,start.py);
                ctx.lineTo(end.px,end.py);
            }
            ctx.strokeStyle = start === pick || ends.has(pick) ? '#ffdc91' : '#b9d9ff40';
            ctx.stroke();
        }
        ctx.textAlign = 'center';
        for (const group of hits) {
            const {px,py} = group;
            ring(ctx, px, py, 18, '#95ceff');
            ctx.fillStyle = '#142747';
            ctx.fill();
            ctx.fillStyle = '#fff';
            ctx.font = '13px system-ui';
            ctx.fillText(group.group.length,px,py+5);
        }
        visible.sort((a,b) => Number(b === pick) - Number(a === pick) || b.links.length - a.links.length);
        hits.push(...visible);
        const rect = document.querySelector('.intro').getBoundingClientRect();
        const blocked = [[0,0,rect.right,rect.bottom - canvas.getBoundingClientRect().top]];
        for (const node of visible) {
            const active = pick === node;
            const color = colors[node.kind];
            const radius = active ? 22 : node.kind === 'page' ? 15 : 11;
            ctx.globalAlpha = !pick || active || near.has(node) ? 1 : .55;
            ctx.save();
            ctx.translate(node.px,node.py);
            const glow = ctx.createRadialGradient(0,0,0,0,0,radius * 3);
            glow.addColorStop(0,color + 'a0');
            glow.addColorStop(.4,color + '29');
            glow.addColorStop(1,color + '00');
            ctx.fillStyle = glow;
            ctx.fillRect(-radius*3,-radius*3,radius*6,radius*6);
            ctx.lineWidth = 1;
            if (active) {
                ring(ctx,0,0,29,color);
                ring(ctx,0,0,34,color + '70');
                for (let i=0;i<4;i++) {
                    ctx.rotate(tau/4);
                    star(ctx,0,29,4,color);
                }
            }
            if (node.kind === 'entity') ring(ctx,0,0,radius*.82,color);
            if (node.kind === 'page' || node.kind === 'section') {
                ctx.save();
                ctx.rotate(Math.PI/4);
                ctx.strokeStyle = color;
                ctx.strokeRect(-radius*.79,-radius*.79,radius*1.58,radius*1.58);
                ctx.restore();
            }
            star(ctx,0,0,radius,color,node.kind === 'record' ? 6 : 4);
            star(ctx,0,0,radius*.65,'#fff');
            ctx.restore();
            ctx.globalAlpha = 1;
            const limit = width < 640 ? 9 : 17;
            const label = node.label.length > limit ? node.label.slice(0,limit) + '…' : node.label;
            ctx.font = (active ? '16px' : '14px') + ' "Hiragino Mincho ProN",serif';
            const half = ctx.measureText(label).width / 2 + 6;
            const x = Math.max(half,Math.min(width-half,node.px));
            const y = node.py + (active ? 54 : radius + 21);
            if (!active && blocked.some(([l,t,r,b]) => x+half>l && x-half<r && y+6>t && y-16<b)) continue;
            if (!active && hits.some(other => Math.abs(other.px-x)<half+10 && Math.abs(other.py-y+5)<22)) continue;
            blocked.push([x-half,y-16,x+half,y+6]);
            ctx.lineWidth = 4;
            ctx.strokeStyle = '#071126dd';
            ctx.strokeText(label,x,y);
            ctx.fillStyle = active ? color : '#e4eaff';
            ctx.fillText(label,x,y);
        }
    }

    function element(tag,label,cls) {
        const el = document.createElement(tag);
        el.textContent = label;
        if (cls) el.className = cls;
        return el;
    }
    function link(url,label) {
        const a = element('a',label);
        a.href = url;
        info.append(a);
    }
    function list(entries) {
        let index = 0;
        function more() {
            for (const [node,relation] of entries.slice(index,index+30)) {
                const button = element('button',node.label,'item ' + node.kind);
                button.append(element('small',relation));
                button.onclick = () => show(node);
                info.append(button);
            }
            index += 30;
            if (index < entries.length) {
                const next = element('button','続きを表示 · 残り ' + (entries.length-index));
                next.onclick = () => { next.remove(); more(); };
                info.append(next);
            }
        }
        more();
    }
    function open(title) {
        panel.hidden = false;
        info.replaceChildren(element('h2',title));
        panel.scrollTop = 0;
        byId('close').focus({preventScroll:true});
    }
    function show(node) {
        selected = node;
        hover = null;
        open(node.label);
        info.prepend(element('small',kinds[node.kind]));
        if (node.kind === 'ley') {
            if (node.markdown) info.append(element('p', node.markdown, 'ley-source'));
            if (node.id.startsWith('ley/')) link('/' + node.id, '引用元を確認');
        } else if (node.kind === 'record') {
            info.append(byId('record-' + node.id).content.cloneNode(true));
        } else {
            if (node.kind === 'page') link('/wiki/' + node.id,'本文を読む');
            if (node.kind === 'section') link('/sections/' + node.id,'節を読む');
            if (node !== focus) link('/graph/' + node.kind + '/' + node.id,'詳細グラフへ');
        }
        if (node.links.length) {
            info.append(element('h3','つながり · ' + node.links.length));
            list(node.links);
        }
        travel(node.x * scaleX + (width > 720 ? panel.offsetWidth * .53 / view.k : 0),
               node.y * scaleY + (width <= 720 ? panel.offsetHeight * .5 / view.k : 0));
    }
    function close() {
        selected = focus;
        panel.hidden = true;
        byId('directory').focus({preventScroll:true});
        refresh();
    }
    byId('close').onclick = close;
    byId('directory').onclick = () => {
        open('星の一覧');
        const filter = element('input','');
        filter.type = 'search';
        filter.placeholder = '表示中の星を探す';
        filter.setAttribute('aria-label',filter.placeholder);
        info.append(filter);
        function update() {
            while (filter.nextSibling) filter.nextSibling.remove();
            const term = filter.value.normalize('NFKC').toLowerCase().trim();
            const results = nodes.filter(n => n.label.normalize('NFKC').toLowerCase().includes(term));
            if (!results.length) info.append(element('p','該当する星はありません。'));
            list(results.map(n => [n,kinds[n.kind]]));
        }
        filter.oninput = update;
        update();
    };
    document.addEventListener('keydown',e => {
        if (e.key === 'Escape') close();
    });
    function zoom(factor,x=width/2,y=centerY()) {
        const next = Math.max(.35,Math.min(zoomMax,view.k * factor));
        view.x += (x-width/2) * (1/view.k - 1/next);
        view.y += (y-centerY()) * (1/view.k - 1/next);
        view.k = next;
        refresh();
    }
    byId('plus').onclick = () => zoom(1.4);
    byId('minus').onclick = () => zoom(1/1.4);
    byId('reset').onclick = () => {view = {x:0,y:0,k:1};close()};
    document.addEventListener('click',e => {
        if (e.target.closest('a')) history.replaceState({view},'');
    });
    canvas.onwheel = e => {
        e.preventDefault();
        zoom(Math.exp(-e.deltaY*.002), e.offsetX, e.offsetY);
    };
    const pointers = new Map();
    const distance = (a,b) => Math.hypot(a.px-b.px,a.py-b.py);
    const hit = p => hits.reduce((nearest,n) => distance(n,p)<(nearest ? distance(nearest,p) : 22) ? n : nearest, null);
    const point = e => ({px:e.offsetX,py:e.offsetY});
    let start;
    canvas.onpointerdown = e => {
        flight = null;
        canvas.setPointerCapture(e.pointerId);
        pointers.set(e.pointerId, point(e));
        start = pointers.size === 1 ? point(e) : null;
    };
    canvas.onpointermove = e => {
        const p = point(e);
        const old = pointers.get(e.pointerId);
        if (!old) {
            const target = hit(p);
            const next = target?.id ? target : null;
            if (hover !== next) {hover = next;refresh()}
            canvas.style.cursor = target ? 'pointer' : 'grab';
            return;
        }
        if (start && distance(start,p)>5) start = null;
        pointers.set(e.pointerId,p);
        const other = [...pointers.values()].find(q => q !== p);
        if (other) zoom(distance(p,other)/Math.max(1,distance(old,other)),other.px,other.py);
        else {
            view.x -= (p.px-old.px)/view.k;
            view.y -= (p.py-old.py)/view.k;
            refresh();
        }
    };
    canvas.onpointerleave = () => { hover = null; refresh() };
    canvas.onpointercancel = e => {pointers.delete(e.pointerId);start = null};
    canvas.onpointerup = e => {
        pointers.delete(e.pointerId);
        if (!start) return;
        start = null;
        const p = point(e);
        const target = hit(p);
        if (target?.group) zoom(2,p.px,p.py);
        else if (target) show(target);
        else {
            const edge = lines.find(([a,b]) => {
                const dx = b.px-a.px, dy = b.py-a.py;
                const t = ((p.px-a.px)*dx+(p.py-a.py)*dy)/(dx*dx+dy*dy);
                return t>=0 && t<=1 && Math.hypot(p.px-a.px-t*dx,p.py-a.py-t*dy)<7;
            });
            if (edge) {
                const [a,b,label] = edge;
                open(label);
                list([[a,'始点'],[b,'終点']]);
            } else close();
        }
    };
}
