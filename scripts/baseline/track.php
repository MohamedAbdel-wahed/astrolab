<?php
// track() of the Laravel PHP adapter through its facade, inside a Testbench application.
//   latency N   times N calls; flushes every 2000, outside the timed call
//   trace       a marked region of calls for strace (TRACK_SABOTAGE=1 writes a file inside it)
declare(strict_types=1);

require '/adapter/vendor/autoload.php';

use Astrolab\Facades\Astrolab;
use Astrolab\Tests\TestCase;

$app = new class('bench') extends TestCase
{
    public function start(): void
    {
        $this->setUp();
        config()->set('astrolab.engine.mode', 'cli');
        config()->set('astrolab.engine.binary', '/engine/astrolab');
        config()->set('astrolab.storage.root', '/tmp/store');
        $toml = '/tmp/astrolab-'.getmypid().'.toml';
        file_put_contents($toml, "[storage]\nroot = \"/tmp/store\"\n");
        config()->set('astrolab.engine.config', $toml);
    }
};
$app->start();

function props(int $i): array
{
    return ['amount' => 45_075 + $i % 997, 'city' => 'Cairo', 'user_id' => 'u'.($i % 200_000),
        'product_id' => 'p'.($i % 2000), 'coupon' => 'SPRING', 'path' => '/checkout/confirm'];
}

function report(string $scenario, array $ns): void
{
    sort($ns);
    $at = fn (float $q) => $ns[(int) min(count($ns) - 1, ceil($q * count($ns)) - 1)] / 1000;
    printf("RESULT|php|%s|%d|%.2f|%.2f|%.2f|%.1f\n", $scenario, count($ns), $at(0.5), $at(0.99),
        $at(0.999), end($ns) / 1000);
}

[, $mode] = $argv;
if ($mode === 'latency') {
    $calls = (int) $argv[2];
    $scenario = $argv[3];
    $ns = $flushes = [];
    for ($i = 0; $i < $calls; $i++) {
        $p = props($i);
        $start = hrtime(true);
        Astrolab::track('order_paid', $p);
        $ns[] = hrtime(true) - $start;
        if ($i % 2000 === 1999) {
            $start = hrtime(true);
            app('astrolab')->flush();
            $flushes[] = hrtime(true) - $start;
        }
    }
    report($scenario, $ns);
    if ($scenario === 'single caller') {
        report('flush() of 2000 events (not part of track)', $flushes);
        $written = 0;
        foreach (glob('/tmp/store/events/raw/*/*.ndjson') as $file) {
            $written += count(file($file));
        }
        echo "written by the flushes: $written\n";
    }
} else {
    // The classes a first call needs are loaded before the region, and reported apart.
    if ($mode === 'first') {
        file_exists('/nonexistent/ASTRO_BEGIN');
        Astrolab::track('order_paid', props(0));
        file_exists('/nonexistent/ASTRO_END');
        exit;
    }
    Astrolab::track('order_paid', props(0));
    file_exists('/nonexistent/ASTRO_BEGIN');
    for ($i = 1; $i <= 3000; $i++) {
        Astrolab::track('order_paid', props($i));
    }
    if (getenv('TRACK_SABOTAGE')) {
        file_put_contents('/tmp/sabotage', 'x');
    }
    file_exists('/nonexistent/ASTRO_END');
}
