<?php

declare(strict_types=1);

use Astrolab\Dashboard\Advice;
use Astrolab\Dashboard\Problem;
use Astrolab\Support\Check;
use Astrolab\Support\Settings;

function advice(array $checks, array $config = []): array
{
    return (new Advice(new Settings(array_replace(require dirname(__DIR__, 2).'/config/astrolab.php', $config), '/srv/app')))->on($checks);
}

/** What the page shows of one check. */
function told(string $status, string $name, string $message): string
{
    return implode(' | ', array_map(static fn (Problem $p): string => $p->title.' | '.$p->why.' | '.implode(' | ', array_map(static fn (array $s): string => implode(' ', $s), $p->steps)), advice([new Check($status, $name, $message)])));
}

it('says once what two checks found, as bad as the worse', function () {
    $found = advice([
        new Check('WARN', 'engine sha256', 'does not match astrolab.engine.sha256'),
        new Check('FAIL', 'engine', 'engine.sha256 does not match this binary'),
        new Check('FAIL', 'source nginx_error', 'base_dir does not exist or is not readable'),
        new Check('FAIL', 'engine', 'source nginx_error: the path is refused'),
        new Check('WARN', 'source app_log hard links', '2 file(s) have a link count above 1 (documented limitation, A19)'),
        new Check('WARN', 'engine', 'app_log/laravel.log: link count is 2 (hard-linked)'),
        new Check('WARN', 'engine', 'app_log/laravel-1.log: link count is 2 (hard-linked)'),
        new Check('WARN', 'engine', 'and 6 more warnings'),
    ]);

    expect(array_map(static fn (Problem $p): array => [$p->status, $p->title], $found))->toBe([
        ['FAIL', 'The engine is not the file you installed'],
        ['FAIL', '“Nginx errors” cannot be read'],
        ['WARN', 'Some files in “Laravel log” have a second name'],
    ]);
});

it('leaves out what is normal on a Laravel server', function (string $name, string $message) {
    expect(advice([new Check('WARN', $name, $message)]))->toBe([]);
})->with([
    ['engine signature', 'configured, but Astrolab does not check it: use cosign or minisign'],
    ['engine', 'engine.signature is not set; the signature cannot be checked'],
    ['engine', 'no daemon socket exists; engine.mode auto will use the CLI'],
    ['source app_log permissions', 'any user of the server may write in base_dir'],
    ['engine', 'app_log: directory is group- or other-writable (mode 0775)'],
    ['engine', 'nginx: directory is not owned by the running user'],
]);

it('names the fix', function (string $status, string $name, string $message, string ...$parts) {
    expect(told($status, $name, $message))->toContain(...$parts);
})->with([
    ['FAIL', 'engine binary', 'missing or not executable (astrolab.engine.binary)', 'php artisan astrolab:update'],
    ['FAIL', 'engine version', 'binary is 0.1.0 but astrolab.engine.version pins 0.3.0', 'Binary is 0.1.0', 'php artisan astrolab:update'],
    ['FAIL', 'engine version', 'could not run the binary: engine_unavailable', 'does not start', 'storage/astrolab/bin/astrolab version'],
    ['WARN', 'engine sha256', 'astrolab.engine.sha256 is not set; integrity is unverified', 'ASTROLAB_BINARY_SHA256='],
    ['FAIL', 'storage root', 'does not exist; run astrolab:install', 'php artisan astrolab:install'],
    ['FAIL', 'storage mode', 'is 0700, expected 0750', 'chmod 0750 storage/app/astrolab'],
    ['FAIL', 'engine', 'storage.export_dir has mode 0700, configured 0750', 'chmod 0750 storage/app/astrolab/exports'],
    ['WARN', 'storage write', 'this user may not write in storage.root, so events are not recorded', 'cannot record events', "'root' => 'storage/app/astrolab'"],
    ['FAIL', 'storage placement', 'storage.root resolves under the web-served public directory', 'download your events'],
    ['WARN', 'engine config', 'astrolab.toml no longer matches config/astrolab.php', 'astrolab:install --engine-config'],
    ['FAIL', 'daemon ping', 'engine_unavailable', 'php artisan astrolab:daemon'],
    ['FAIL', 'engine', 'socket exists but the daemon did not answer ping', 'php artisan astrolab:daemon'],
    ['WARN', 'engine', 'app_log: directory is group- or other-writable (mode 0777)', 'chmod o-w storage/logs'],
    ['WARN', 'engine', 'source events: no raw event directory yet (nothing ingested)', 'Astrolab::track('],
    ['FAIL', 'engine', 'max_group_cardinality exceeds max_distinct_states', 'Max_group_cardinality', 'config/astrolab.php'],
    ['WARN', 'engine', 'max_concurrent_queries x max_memory_mb is 4096 MiB, more than this host\'s 2048 MiB of RAM', 'more memory', 'max_memory_mb'],
    ['FAIL', 'engine', 'ip_strategy is hash but $ASTROLAB_HASH_KEY is not set', 'random_bytes(32)', 'ASTROLAB_HASH_KEY='],
    ['WARN', 'source app_log size', '/srv/app/storage/logs/laravel.log is 1.2 GB. LOG_STACK=daily', 'laravel.log is 1.2 GB', "LOG_STACK=daily\nLOG_DAILY_DAYS=14", 'php artisan config:cache', 'rm storage/logs/laravel.log'],
    ['WARN', 'source app_log size', '/srv/app/storage/logs/laravel.log is 1.2 GB. It is from before there was a file for each day', 'very big', 'rm storage/logs/laravel.log'],
    ['WARN', 'astrolab', 'switched off (ASTROLAB_ENABLED): events are not recorded', 'ASTROLAB_ENABLED=true'],
    ['FAIL', 'something new', 'went wrong', 'Something new', 'went wrong', 'astrolab:doctor'],
]);

it('takes the command for a closed log from doctor', function () {
    expect(advice([new Check('FAIL', 'source nginx_error', 'the user forge may not read /x/a.log. Run: sudo setfacl -m u:forge:r /x/a.log For files made there later: sudo setfacl -d -m u:forge:r /x')])[0]->steps)
        ->toBe([
            ['Allow reading it, and nothing else:', 'sudo setfacl -m u:forge:r /x/a.log'],
            ['A rotated log gets a new file, which is closed again. This also opens every file made in that folder from now on:', 'sudo setfacl -d -m u:forge:r /x'],
        ]);
});

it('writes paths as they are typed in the application’s folder, quoted where a shell needs it', function (string $dir, string $command) {
    $sources = ['app_log' => ['kind' => 'logs', 'base_dir' => $dir]];
    $found = advice([new Check('WARN', 'engine', 'app_log: directory is group- or other-writable (mode 0777)')], ['sources' => $sources]);

    expect($found[0]->steps[0][1])->toBe($command);
})->with([
    ['storage/logs', 'chmod o-w storage/logs'],
    ['/srv/app/storage/logs', 'chmod o-w storage/logs'],
    ['/srv/application/logs', 'chmod o-w /srv/application/logs'],
    ["/var/my app's logs", "chmod o-w '/var/my app'\\''s logs'"],
]);
