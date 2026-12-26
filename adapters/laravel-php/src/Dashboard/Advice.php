<?php

declare(strict_types=1);

namespace Astrolab\Dashboard;

use Astrolab\Support\Check;
use Astrolab\Support\Settings;

/**
 * Turns what doctor found into what to do about it. Doctor and the engine check some things twice,
 * each in its own words, and some of what they note is normal on a Laravel server: here a problem is
 * said once, and what needs nothing done is left out. `astrolab:doctor` still prints every check.
 */
final class Advice
{
    private const CONFIG = 'php artisan astrolab:install --engine-config';

    private const UPDATE = 'php artisan astrolab:update';

    public function __construct(private readonly Settings $settings) {}

    /**
     * @param  list<Check>  $checks
     * @return list<Problem>
     */
    public function on(array $checks): array
    {
        $problems = [];
        foreach ($checks as $check) {
            if ($check->status === Check::PASS) {
                continue;
            }
            $problem = $this->about($check);
            if ($problem === null) {
                continue;
            }
            $before = $problems[$problem->key] ?? null;
            // Said twice, it is as bad as the worse of the two.
            if ($before === null || ($before->status === Check::WARN && $check->status === Check::FAIL)) {
                $problems[$problem->key] = $problem;
            }
        }

        return array_values($problems);
    }

    private function about(Check $check): ?Problem
    {
        $said = $check->message;
        $is = static fn (string $pattern): bool => preg_match($pattern, $said) === 1;
        $make = static fn (string $key, string $title, string $why, array $steps): Problem => new Problem($check->status, $key, $title, $why, $steps);
        $file = $this->short($this->settings->binary());
        $root = $this->short($this->settings->path((string) $this->settings->get('storage.root', 'storage/astrolab')));
        $mode = $this->settings->rootMode();

        return match (true) {
            // Nothing to do: no release is signed yet, the engine starts by itself when no daemon
            // runs, and Laravel's own storage/logs is writable by the web server's group.
            str_starts_with($check->name, 'engine signature'), $is('/engine\.signature/'),
            $check->name === 'daemon socket' && $check->status === Check::WARN, $is('/^no daemon socket exists/'),
            str_ends_with($check->name, ' permissions'), $is('/directory is not owned by the running user|scan stopped after/'),
            $is('/^and \d+ more warnings$/') => null,

            $check->name === 'astrolab' => $make('off', 'Astrolab is switched off', 'New events are not recorded.', [['Switch it on in .env:', 'ASTROLAB_ENABLED=true']]),

            $check->name === 'engine binary', $check->name === 'engine doctor' && $is('/no engine binary/') => $make('engine', 'The engine is missing', 'It is the program that records and reads everything here. It should be at '.$file.', and executable.', [['Download it:', self::UPDATE]]),
            $check->name === 'engine version' && $is('/could not run/') => $make('engine', 'The engine does not start', 'It is the program that records and reads everything here.', [['See what it says:', $file.' version'], ['Then get it again:', 'rm '.$file.' && '.self::UPDATE]]),
            $check->name === 'engine version', $is('/^this binary is .* but engine\.version pins/') => $make('version', 'The engine and the package are of different versions', ucfirst($said).'.', [['Bring them together:', self::UPDATE]]),
            $is('/sha256 (is not set|does not match|matches)|does not match astrolab\.engine\.sha256|to verify engine\.sha256/') => $this->checksum($check, $file),

            $check->name === 'storage root', $is('/^storage\.(root|export_dir) (does not exist|is not a directory)/') => $make('storage', 'Astrolab’s folder is missing', 'Events and exports are kept in '.$root.'.', [['Make it:', 'php artisan astrolab:install']]),
            $check->name === 'storage write' => $make('write', 'The website cannot record events', 'The folder for them, '.$root.', belongs to another user of the server. Logs are not affected.', [['Let the website make its own: set these under storage in config/astrolab.php:', "'root' => 'storage/app/astrolab',\n'export_dir' => 'storage/app/astrolab/exports',"], ['Then tell the engine:', self::CONFIG]]),
            $check->name === 'storage mode', $is('/^storage\.root has mode/') => $make('mode', 'Astrolab’s folder has the wrong permissions', 'Other users of the server may be able to read your events, or PHP may not be able to write them.', [['Set them:', 'chmod '.$mode.' '.$root]]),
            $is('/^storage\.export_dir has mode/') => $make('export mode', 'The folder for exports has the wrong permissions', 'Other users of the server may be able to read your exports, or PHP may not be able to write them.', [['Set them:', 'chmod '.$mode.' '.$this->short($this->settings->path((string) $this->settings->get('storage.export_dir', 'storage/astrolab/exports')))]]),
            $check->name === 'storage placement', $is('/^storage\.root resolves under/') => $make('public', 'Anyone may be able to download your events', 'Astrolab’s folder is inside a folder that the web server gives to visitors.', [['Move it, and set its new place as storage.root in config/astrolab.php, for example:', "'root' => 'storage/astrolab',"], ['Then tell the engine:', self::CONFIG]]),

            $check->name === 'engine config' => $make('config', $is('/could not be read/') ? 'The engine’s settings cannot be read' : 'The engine does not have your latest settings', 'It reads astrolab.toml, which is written from config/astrolab.php.', [['Write it again:', self::CONFIG]]),

            $check->name === 'daemon socket', $check->name === 'socket mode', $check->name === 'socket owner', $check->name === 'daemon ping', $is('/^(engine\.mode is daemon|engine\.socket exists|socket |daemon answered)/') => $make('daemon', 'The engine that should be running does not answer', 'It has to run as the same user as PHP. Its socket: '.$this->short($this->settings->socket()).'.', [['Start it, or restart it in your process manager:', 'php artisan astrolab:daemon']]),

            str_ends_with($check->name, ' size') => $this->big($check),
            $is('/ Run: /') => $this->closed($check),
            preg_match('/^source (.+) hard links$/', $check->name, $m) === 1, preg_match('/^(\S+?)\/.*link count is/', $said, $m) === 1 => $make('links '.$m[1], 'Some files in “'.$this->label($m[1]).'” have a second name', 'They are hard links, so Astrolab may be reading a file that belongs somewhere else. If you or your backup tool made them, nothing is wrong.', [['See which:', 'find '.$this->folder($m[1]).' -type f -links +1']]),
            preg_match('/^(\S+): directory is group- or other-writable \(mode (\d+)\)/', $said, $m) === 1 => (octdec($m[2]) & 0002) === 0 ? null : $make('open '.$m[1], 'Any user of the server can change “'.$this->label($m[1]).'”', 'They could add false entries or remove real ones.', [['Allow only its owner and group:', 'chmod o-w '.$this->folder($m[1])]]),
            $is('/no raw event directory yet/') => $make('events', 'No events yet', 'The first page fills when your application tracks one.', [['For example, where a user signs up:', "Astrolab::track('user_signed_up');"]]),
            preg_match('/^source (\S+?):? ?$/', $check->name, $m) === 1, preg_match('/^source (\S+): /', $said, $m) === 1 => $make('source '.$m[1], '“'.$this->label($m[1]).'” cannot be read', 'Its folder, '.$this->folder($m[1]).', does not exist or PHP may not open it.', [['Check base_dir of '.$m[1].' in config/astrolab.php, then:', self::CONFIG]]),

            $is('/MiB of RAM$/') => $make('memory', 'Astrolab may use more memory than the server has', ucfirst($said).'.', [['Lower one of the two under limits in config/astrolab.php, for example:', "'max_memory_mb' => 256,"], ['Then tell the engine:', self::CONFIG]]),
            $check->name === 'limits', $is('/^max_\w+ (exceeds|is 0)|^timeout_ms is 0/') => $make('limits '.strtok($said, ' '), 'Two limits do not fit together', ucfirst($said).'.', [['Change it under limits in config/astrolab.php, then:', self::CONFIG]]),

            $check->name === 'hash key', $is('/^ip_strategy is hash|shorter than 32 bytes/') => $make('hash key', 'The key that hides IP addresses is missing or too short', 'Without a good key, a hidden address can be worked out again.', [['Make one:', 'php -r "echo bin2hex(random_bytes(32));"'], ['Put it in .env:', $this->settings->get('ingest.privacy.hash_key_env', 'ASTROLAB_HASH_KEY').'=the key']]),

            $check->name === 'reports' => $make('reports', 'Two reports have the same name', $said, [['Rename one of the classes.', null]]),
            $check->name === 'reports skipped' => $make('skipped '.$said, 'A report is left out', $said, []),
            str_starts_with($check->name, 'schedule') => $make('schedule', 'Old events are not tidied up', 'It is switched on in config/astrolab.php, but Laravel’s scheduler does not have it.', [['See what the scheduler has:', 'php artisan schedule:list']]),

            default => $make($check->name.' '.$said, ucfirst($check->name), $said, [['See every check:', 'php artisan astrolab:doctor']]),
        };
    }

    private function checksum(Check $check, string $file): Problem
    {
        $sha = is_file($this->settings->binary()) ? hash_file('sha256', $this->settings->binary()) : false;
        $line = 'ASTROLAB_BINARY_SHA256='.($sha === false ? 'its SHA-256' : $sha);

        return $check->status === Check::FAIL
            ? new Problem($check->status, 'checksum', 'The engine is not the file you installed', 'Its checksum is not the one in your .env, so the file was replaced or damaged.', [
                ['If you replaced it yourself, put its checksum in .env:', $line],
                ['If you did not, get the published one again. It says which line to put in .env:', 'rm '.$file.' && '.self::UPDATE],
            ])
            : new Problem($check->status, 'checksum', 'Nobody would notice if the engine were replaced', 'With its checksum in .env, Astrolab warns you when the file changes.', [['Add this line to .env:', $line]]);
    }

    private function big(Check $check): Problem
    {
        preg_match('/^(.+) is ([\d.]+ GB)\. (.*)$/D', $check->message, $m);
        [, $path, $size, $fix] = $m + ['', '', '', ''];
        $delete = ['Delete the old file once you no longer need what is in it:', 'rm '.$this->short($path)];

        return new Problem($check->status, $check->name, 'Your Laravel log is very big', basename($path).' is '.$size.'. It fills the disk and takes long to search.', str_contains($fix, '=')
            ? [['Make a new file each day and keep 14 days. Put this in .env:', $fix."\nLOG_DAILY_DAYS=14"], ['If your site caches its settings, load the new ones:', 'php artisan config:cache'], $delete]
            : [$delete]);
    }

    /** Doctor already names the file and the command that opens it. */
    private function closed(Check $check): Problem
    {
        $name = substr($check->name, 7);
        [$why, $run] = explode(' Run: ', $check->message, 2);
        [$run, $keep] = explode(' For files made there later: ', $run, 2) + [1 => null];

        return new Problem($check->status, 'source '.$name, '“'.$this->label($name).'” cannot be read', ucfirst($why), [
            ['Allow reading it, and nothing else:', $run],
            ...($keep === null ? [] : [['A rotated log gets a new file, which is closed again. This also opens every file made in that folder from now on:', $keep]]),
        ]);
    }

    private function folder(string $source): string
    {
        return $this->short($this->settings->path($source === 'storage'
            ? (string) $this->settings->get('storage.root', 'storage/astrolab')
            : (string) $this->settings->get('sources.'.$source.'.base_dir', 'storage/logs')));
    }

    private function label(string $source): string
    {
        return $source === 'storage' ? 'Astrolab’s folder' : Logs::label($source);
    }

    /** As it is typed in the application's folder. */
    private function short(string $path): string
    {
        $base = rtrim($this->settings->path('.'), './').'/';

        $short = str_starts_with($path, $base) ? substr($path, strlen($base)) : $path;

        return preg_match('#^[\w./-]+$#D', $short) === 1 ? $short : "'".str_replace("'", "'\\''", $short)."'";
    }
}
