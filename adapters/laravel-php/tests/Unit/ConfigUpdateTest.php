<?php

declare(strict_types=1);

use Astrolab\Tests\Support\Engine as Dirs;
use Astrolab\Update\ConfigUpdate;

function packageConfig(): string
{
    return dirname(__DIR__, 2).'/config/astrolab.php';
}

function published(string $tag): string
{
    return (string) file_get_contents(dirname(__DIR__)."/Fixtures/configs/$tag.php");
}

function planFor(string $code, ?string $engine = '0.1.0', ?string $package = null): ConfigUpdate
{
    $file = Dirs::dir().'/astrolab.php';
    file_put_contents($file, $code);

    return ConfigUpdate::plan($file, $package ?? packageConfig(), $engine);
}

function loaded(string $code): array
{
    $file = Dirs::dir().'/c.php';
    file_put_contents($file, $code);

    return require $file;
}

/** `$code` with one thing replaced, which has to be there. */
function edited(string $code, string $from, string $to): string
{
    expect($code)->toContain($from);

    return str_replace($from, $to, $code);
}

/** The config of 0.2.0 with what later versions added: nothing is missing from it. */
function upToDate(): string
{
    return (string) planFor(published('v0.2.0'))->code;
}

/** Every line of `$old` is still in `$new`, in the same order. */
function keepsLines(string $old, string $new): bool
{
    $lines = explode("\n", $new);
    $at = 0;
    foreach (explode("\n", $old) as $line) {
        while (isset($lines[$at]) && $lines[$at] !== $line) {
            $at++;
        }
        if (! isset($lines[$at])) {
            return false;
        }
        $at++;
    }

    return true;
}

it('brings the published config of 0.1 to the new keys and a working dashboard', function (string $tag) {
    $plan = planFor(published($tag));
    $new = loaded((string) $plan->code);
    $package = loaded((string) file_get_contents(packageConfig()));

    expect($plan->left)->toBe([])
        ->and($plan->added)->toContain('enabled')
        ->and($new['enabled'])->toBeTrue()
        ->and($new['dashboard'])->toBe($package['dashboard'])
        ->and($plan->code)->toContain('// ─── On or off', '// Open to everyone only where APP_ENV is `local`.')
        ->not->toContain('off by default, gated when on')
        ->and(planFor((string) $plan->code)->code)->toBeNull();
})->with(['v0.1.0', 'v0.1.1']);

it('adds only the switch of the log pages to the config of 0.2.0', function () {
    $mine = published('v0.2.0');
    $plan = planFor($mine);
    $new = loaded((string) $plan->code);

    expect($plan->added)->toBe(['dashboard.logs', 'dashboard.password', 'dashboard.nginx_log', 'dashboard.nginx_timezone'])
        ->and($plan->left)->toBe([])
        ->and($new['dashboard']['logs'])->toBeTrue()
        ->and(keepsLines($mine, (string) $plan->code))->toBeTrue();

    unset($new['dashboard']['logs'], $new['dashboard']['password'], $new['dashboard']['nginx_log'], $new['dashboard']['nginx_timezone']);
    expect($new)->toBe(loaded($mine));
});

it('has nothing to do for a config that is up to date', function () {
    $plan = planFor(upToDate());

    expect($plan->code)->toBeNull()->and($plan->added)->toBe([])->and($plan->left)->toBe([]);
});

it('keeps the application\'s changes, comments and order', function (string $tag) {
    $mine = edited(published($tag), "'timeout_ms' => 5_000,", "'timeout_ms' => 9_999, // slow disk");
    $mine = edited($mine, "        'max_memory_mb' => 1_024,\n", '');
    $mine = edited($mine, "return [\n", "// ours\nreturn [\n\n    'mine' => ['a' => [1, 2]],\n");

    $plan = planFor($mine);
    $new = loaded((string) $plan->code);

    expect($plan->left)->toBe([])
        ->and($plan->added)->toContain('limits.max_memory_mb')
        ->and($new['limits']['timeout_ms'])->toBe(9_999)
        ->and($new['limits']['max_memory_mb'])->toBe(1_024)
        ->and(array_keys($new['limits'])[1])->toBe('max_memory_mb')
        ->and($new['mine'])->toBe(['a' => [1, 2]])
        ->and($plan->code)->toContain("        'max_memory_mb' => 1_024,\n");

    if ($tag === 'v0.2.0') {
        expect(keepsLines($mine, (string) $plan->code))->toBeTrue();
    }
})->with(['v0.1.0', 'v0.1.1', 'v0.2.0']);

it('leaves a changed 0.1 dashboard section and says so', function () {
    $mine = edited(published('v0.1.1'), "'gate' => 'viewAstrolab',", "'gate' => 'mine',");

    $plan = planFor($mine);

    expect(loaded((string) $plan->code)['dashboard'])->toBe(['enabled' => false, 'path' => '/astrolab', 'gate' => 'mine'])
        ->and(implode($plan->left))->toContain("'dashboard' section", 'left as it is');
});

it('keeps a comment of theirs above the old dashboard section', function () {
    $mine = edited(published('v0.1.1'), "    'dashboard' => [", "    // ask Sam first\n    'dashboard' => [");

    $plan = planFor($mine);

    expect($plan->code)->toContain('// ask Sam first')->not->toContain('// ─── Dashboard ───')
        ->and(loaded((string) $plan->code)['dashboard']['enabled'])->toBeTrue();
});

it('adds a key after the last one when that has no trailing comma', function () {
    $mine = "<?php\n\nreturn [\n    'queue' => [\n        'connection' => 'redis' // ours\n    ]\n];\n";

    $plan = planFor($mine);
    $new = loaded((string) $plan->code);

    expect($new['queue'])->toBe(['connection' => 'redis', 'queue' => null])
        ->and($plan->code)->toContain("'connection' => 'redis', // ours\n        'queue' => null,")
        ->and(array_keys($new))->toEqualCanonicalizing(array_keys(loaded(published('v0.2.0'))));
});

it('prints what it cannot place and does not touch it', function (string $queue) {
    $mine = "<?php\n\n\$mine = ['connection' => 'redis'];\n\nreturn [\n    'queue' => $queue,\n];\n";

    $plan = planFor($mine);

    expect(implode($plan->left))->toContain("Add 'queue.queue'", "'queue' => null")
        ->and($plan->added)->not->toContain('queue.queue')
        ->and($plan->code)->toContain("'queue' => $queue,");
})->with(['a variable' => '$mine', 'one line' => "['connection' => 'redis']", 'a spread' => "[\n        ...\$mine,\n    ]"]);

it('changes nothing in a file it cannot read as a plain array', function (string $mine) {
    $plan = planFor($mine);

    expect($plan->code)->toBeNull()->and($plan->left)->not->toBe([]);
})->with([
    'built' => "<?php\n\nreturn array_merge([], ['engine' => []]);\n",
    'declares a function' => "<?php\n\nfunction astrolab_test_helper() {}\n\nreturn [\n];\n",
    'does not load' => "<?php\n\nthrow new RuntimeException('no');\n",
]);

it('keeps Windows line endings', function () {
    $plan = planFor(str_replace("\n", "\r\n", published('v0.1.0')));

    expect($plan->left)->toBe([])
        ->and(preg_match('/(?<!\r)\n/', (string) $plan->code))->toBe(0);
});

it('does not put back a source the application took out', function () {
    $mine = (string) preg_replace("/        'app_log' => \[.*?\n        \],\n/s", '', upToDate());
    expect($mine)->not->toBe(upToDate())->not->toContain("'app_log' =>");

    expect(planFor($mine)->code)->toBeNull();
});

it('moves only a shipped engine version default', function () {
    $mine = upToDate();

    expect(ConfigUpdate::pin(packageConfig()))->toBe('0.3.0')
        ->and(planFor($mine, '0.4.0')->code)->toBe(edited($mine, "'ASTROLAB_ENGINE_VERSION', '0.1.0'", "'ASTROLAB_ENGINE_VERSION', '0.4.0'"))
        ->and(planFor($mine, null)->code)->toBeNull();

    $hard = edited($mine, "env('ASTROLAB_ENGINE_VERSION', '0.1.0')", "'0.1.0'");
    $plan = planFor($hard, '0.4.0');
    expect($plan->code)->toBeNull()->and(implode($plan->left))->toContain("engine.version", '0.4.0');
});

it('writes nothing when the edited file would not load with the same values', function () {
    $mine = edited(published('v0.1.1'), "'key_prefix' => 'astrolab',", "'key_prefix' => uniqid(),");

    $plan = planFor($mine);

    expect($plan->code)->toBeNull()->and(implode($plan->left))->toContain('did not check out', 'enabled');
});
