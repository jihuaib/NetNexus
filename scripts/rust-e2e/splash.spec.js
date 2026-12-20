// Native window ordering is checked at its source, as in test/ci/startup_splash.js.
// Chromium paints the exact shared asset. No Electron or Tauri API is stubbed.
const { test, expect } = require('@playwright/test');
const { readFileSync } = require('node:fs');
const path = require('node:path');
const { pathToFileURL } = require('node:url');

const root = path.resolve(__dirname, '../..');
const desktop = path.join(root, 'rust/apps/desktop');
const read = file => readFileSync(path.resolve(root, file), 'utf8');
const config = JSON.parse(read(path.join(desktop, 'tauri.conf.json')));
const native = read(path.join(desktop, 'src/main.rs'));
const windows = read(path.join(desktop, 'src/windows.rs'));
const platform = read('src/platform/windows.js');
const splash = path.join(root, 'electron/splash.html');
const background = 'rgb(244, 246, 248)';

function ordered(source, ...steps) {
    let start = 0;
    for (const step of steps) {
        const index = source.indexOf(step, start);
        expect(index, 'missing or out of order: ' + step).toBeGreaterThanOrEqual(start);
        start = index + step.length;
    }
}

test('Tauri bundles the shared opaque startup page and hands off to the ready main window', () => {
    const assets = config.build.frontendDist.map(file => path.resolve(desktop, file));
    expect(assets.filter(file => file.endsWith('.html'))).toEqual([splash]);
    expect(assets).toContain(path.join(root, 'electron/assets/logo.png'));
    expect(config.app.windows).toEqual([]);
    expect(native).toMatch(/const SPLASH_BACKGROUND: Color = Color\(244, 246, 248, 255\)/);
    expect(native).toContain('const SPLASH_SIZE: (f64, f64) = (600.0, 500.0)');
    const factory = native.slice(native.indexOf('fn create_splash('), native.indexOf('mod startup {'));
    expect(factory).not.toMatch(/\.transparent\(true\)/);
    ordered(
        factory,
        'WebviewUrl::App("splash.html".into())',
        '.inner_size(SPLASH_SIZE.0, SPLASH_SIZE.1)',
        '.background_color(SPLASH_BACKGROUND)',
        '.shadow(false)',
        '.visible(cfg!(windows))',
        '.on_web_resource_request(',
        '"/splash.html"',
        '"./assets/logo.png"',
        '"./logo.png"',
        '.on_page_load(',
        'PageLoadEvent::Finished',
        'splash_ready.send_replace(true)',
        '.build()?'
    );
    ordered(
        native,
        'tauri_plugin_single_instance::init(',
        'windows::focus_main(app)',
        'create_splash(handle)?',
        'launch(handle.clone())'
    );
    ordered(
        windows,
        'fn focus(',
        'window.show()',
        'window.set_focus()',
        'fn focus_main(',
        'get_webview_window("splash")',
        'get_webview_window("main")'
    );
    ordered(
        native,
        'async fn start(',
        'state.splash_ready.subscribe()',
        'ready.wait_for(|v| *v)',
        'splash.show()',
        'startup::SPLASH_VISIBLE',
        'startup::SERVICE_STARTING',
        'Service::desktop_with_yang_dialogs(',
        'windows::prepare(app, service, windows::Page::Main).await?',
        'startup::WINDOW_RENDERED',
        'startup::COMPLETE',
        'sleep_until(minimum).await',
        'windows::focus(main)',
        'splash.destroy()'
    );
    ordered(
        windows,
        "window.addEventListener('netnexus:ready'",
        "location.replace('/.desktop/ready')",
        'async fn prepare(',
        '.visible(false)',
        '.initialization_script(READY_SCRIPT)',
        'if !same_origin(',
        '"/.desktop/ready" => Ok(())',
        'sender.send(outcome)',
        'timeout(WINDOW_READY_TIMEOUT, rx).await',
        'Ok(window)'
    );
    ordered(
        read('src/app/main.js'),
        "app.mount('#app')",
        'await session.start(code)',
        "mode === 'desktop'",
        'await nextTick()',
        'signalReadyAfterPaint();'
    );
    expect(platform).toContain('requestAnimationFrame(() => requestAnimationFrame(ready))');
    expect(native).toContain('window.updateProgress?.({value}, {text})');
});

async function paintedFrame(page, info, name) {
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    const frame = await page.screenshot({ path: info.outputPath(name + '.png') });
    await info.attach(name, { body: frame, contentType: 'image/png' });
    // Check the composited bitmap as well as the DOM to catch a hidden or blank surface.
    return page.evaluate(async data => {
        const png = Uint8Array.from(atob(data), c => c.charCodeAt(0));
        const bitmap = await createImageBitmap(new Blob([png], { type: 'image/png' }));
        const canvas = document.createElement('canvas');
        canvas.width = bitmap.width;
        canvas.height = bitmap.height;
        const ctx = canvas.getContext('2d');
        ctx.drawImage(bitmap, 0, 0);
        const pixel = (x, y) => Array.from(ctx.getImageData(x, y, 1, 1).data);
        const track = document.querySelector('.progress-bar-container').getBoundingClientRect();
        return [
            pixel(10, 10),
            pixel(10, 1),
            pixel(track.left + 4, track.top + 1),
            pixel(track.right - 4, track.top + 1)
        ];
    }, frame.toString('base64'));
}

test('the shared splash paints an opaque frame and advances through the actual Tauri progress stages', async ({
    page
}, info) => {
    const html = read(splash);
    expect(html).not.toMatch(
        /backdrop-filter\s*:|fadeIn(?:Down|Up)|(?:linear|radial)-gradient\s*\(|(?:box|text)-shadow\s*:/u
    );
    expect(html).toMatch(/--nn-color-bg-body:\s*#f4f6f8/u);
    expect(html).toMatch(/background:\s*var\(--nn-color-bg-body\)/u);
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    await page.setViewportSize({ width: 600, height: 500 });
    await page.goto(pathToFileURL(splash).href);
    await page.bringToFront();
    expect(await page.evaluate(() => document.visibilityState)).toBe('visible');
    await expect(page.getByRole('heading', { name: 'NetNexus' })).toBeVisible();
    await page.getByAltText('NetNexus Logo').evaluate(img => img.decode());
    for (const selector of ['body', '.splash-container']) {
        await expect(page.locator(selector)).toHaveCSS('background-color', background);
        await expect(page.locator(selector)).toHaveCSS('opacity', '1');
    }
    const body = [244, 246, 248, 255],
        primary = [7, 92, 189, 255],
        empty = [217, 224, 230, 255];
    const bar = page.locator('#progressBar');
    const track = page.locator('.progress-bar-container');
    await expect(bar).toHaveCSS('height', '3px');
    await expect(bar).toHaveCSS('width', '0px');
    await expect(page.locator('#loadingPercentage')).toHaveText('0%');
    expect(await paintedFrame(page, info, 'initial')).toEqual([body, primary, empty, empty]);

    const values = new Map(Array.from(native.matchAll(/pub const (\w+): u8 = (\d+);/g), m => [m[1], Number(m[2])]));
    const steps = Array.from(native.matchAll(/progress\(app, startup::(\w+), "([^"]+)"\);/g), m => [
        values.get(m[1]),
        m[2]
    ]);
    expect(steps.map(([percent]) => percent)).toEqual([5, 34, 40, 74, 84, 98, 100]);
    const width = (await track.boundingBox()).width;
    for (const [percent, text] of steps) {
        await page.evaluate(([n, label]) => window.updateProgress(n, label), [percent, text]);
        await expect(page.locator('#loadingText')).toHaveText(text);
        await expect(page.locator('#loadingPercentage')).toHaveText(percent + '%');
        await expect(page.locator('#startupStepList li').last()).toContainText(text);
        if (percent === 40 || percent === 100) {
            await expect.poll(async () => (await bar.boundingBox()).width).toBeCloseTo((width * percent) / 100, 1);
            expect(await paintedFrame(page, info, 'progress-' + percent)).toEqual([
                body,
                primary,
                primary,
                percent === 100 ? primary : empty
            ]);
        }
    }
    await expect(page.locator('#stepsSummary')).toHaveText('6/6 项完成');
    await expect(page.locator('.startup-step-done')).toHaveCount(5);
    expect(errors).toEqual([]);
});

test('the desktop renderer sends its ready event after a complete visible animation frame', async ({ page }) => {
    await page.goto(pathToFileURL(splash).href);
    await page.addScriptTag({
        type: 'module',
        content: platform + '\nwindow.signalReadyAfterPaint = signalReadyAfterPaint;'
    });
    const frames = await page.evaluate(() => {
        let count = 0;
        return new Promise(resolve => {
            window.addEventListener('netnexus:ready', () => resolve(count), { once: true });
            requestAnimationFrame(() => {
                count++;
                requestAnimationFrame(() => count++);
            });
            window.signalReadyAfterPaint();
        });
    });
    expect(frames).toBe(2);
});
