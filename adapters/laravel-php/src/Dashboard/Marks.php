<?php

declare(strict_types=1);

namespace Astrolab\Dashboard;

use Carbon\CarbonImmutable;

/**
 * What a reader has marked as done, so that it need not be read again. A mark is for a problem, not
 * a line: it covers all that the engine counts as the same, up to the moment of the mark. What
 * happens after that shows again. Kept in a file without any text of the log.
 */
final class Marks
{
    /** The engine cuts a message to this many characters in a list. */
    private const CUT = 500;

    /** For each log; the oldest go first. */
    private const MOST = 2000;

    /** @var ?array<string, array<string, int>>  By log, then by problem: when it was marked. */
    private ?array $marks = null;

    public function __construct(private readonly string $path) {}

    public function file(): string
    {
        return $this->path;
    }

    /**
     * @param  array<string, mixed>  $entry
     * @param  mixed  $at  Its time, or that of the latest of a group.
     * @return ?string  "done", "again" (it happened after the mark), "" for no mark, null when it can have none.
     */
    public function state(string $source, array $entry, mixed $at): ?string
    {
        $key = self::key($entry);
        if ($key === null || ! is_string($at) || ($time = strtotime($at)) === false) {
            return null;
        }
        $marked = $this->read()[$source][$key] ?? null;

        return $marked === null ? '' : ($time <= $marked ? 'done' : 'again');
    }

    /**
     * @param  array<string, mixed>  $entry
     * @return bool  False: it could not be kept.
     */
    public function set(string $source, array $entry, bool $done): bool
    {
        $key = self::key($entry);
        if ($key === null) {
            return false;
        }
        $file = @fopen($this->path, 'c+');
        if ($file === false) {
            return false;
        }
        try {
            // Two readers may mark at once: read, change and write under one lock.
            if (! flock($file, LOCK_EX)) {
                return false;
            }
            $marks = self::parse((string) stream_get_contents($file));
            unset($marks[$source][$key]);
            if ($done) {
                $marks[$source][$key] = CarbonImmutable::now()->getTimestamp();
                $marks[$source] = array_slice($marks[$source], -self::MOST, null, true);
            }
            $text = (string) json_encode(array_filter($marks), JSON_FORCE_OBJECT | JSON_INVALID_UTF8_SUBSTITUTE);
            // Written over the old text and then cut, so that a full disk leaves something behind.
            if (! rewind($file) || @fwrite($file, $text) !== strlen($text) || ! fflush($file) || ! ftruncate($file, strlen($text))) {
                return false;
            }
            $this->marks = $marks;

            return true;
        } finally {
            fclose($file);
        }
    }

    /** @return array<string, array<string, int>> */
    private function read(): array
    {
        if ($this->marks !== null) {
            return $this->marks;
        }
        $file = is_file($this->path) ? @fopen($this->path, 'r') : false;
        if ($file === false) {
            return $this->marks = [];
        }
        flock($file, LOCK_SH);
        $text = (string) stream_get_contents($file);
        fclose($file);

        return $this->marks = self::parse($text);
    }

    /** @return array<string, array<string, int>>  Whatever is not a mark is left out. */
    private static function parse(string $text): array
    {
        $marks = [];
        foreach ((array) json_decode($text, true) as $source => $list) {
            foreach (is_array($list) ? $list : [] as $key => $at) {
                if (is_int($at)) {
                    $marks[(string) $source]['k'.ltrim((string) $key, 'k')] = $at;
                }
            }
        }

        return $marks;
    }

    /** @param  array<string, mixed>  $entry */
    private static function key(array $entry): ?string
    {
        $message = $entry['message'] ?? null;
        if (! is_string($message) || trim($message) === '') {
            return null;
        }

        return 'k'.substr(hash('sha256', (string) json_encode([$entry['level'] ?? null, $entry['channel'] ?? null, self::kind($message)], JSON_INVALID_UTF8_SUBSTITUTE)), 0, 32);
    }

    /**
     * The first line without what differs from one time to the next, as `kind_of` in the engine's
     * core/src/entries/shape.rs has it: quoted text, numbers, hexadecimal ids and UUIDs.
     */
    public static function kind(string $message): string
    {
        // A list has only the start of a long message, so no more than that counts anywhere.
        $message = mb_substr($message, 0, self::CUT, 'UTF-8');
        $line = explode("\n", $message, 2)[0];
        // Where a long line is cut depends on the numbers in it, so its very end says nothing.
        $cut = $line === $message && mb_strlen($message, 'UTF-8') === self::CUT;
        $line = rtrim($line);

        $out = '';
        $afterWord = false;
        $unclosed = [];
        for ($i = 0, $length = strlen($line); $i < $length;) {
            $c = $line[$i];
            // An apostrophe inside a word opens nothing.
            if (($c === '"' || ($c === "'" && ! $afterWord)) && ! isset($unclosed[$c])) {
                $close = strpos($line, $c, $i + 1);
                if ($close !== false) {
                    $out .= '?';
                    $i = $close + 1;
                    $afterWord = false;

                    continue;
                }
                $unclosed[$c] = true;
            }
            if (preg_match('/\G[A-Za-z0-9](?:[A-Za-z0-9-]|(?<=[0-9])[.,](?=[0-9]))*/', $line, $m, 0, $i) === 1) {
                $word = $m[0];
                $out .= preg_match('/[0-9]/', $word) === 1 && preg_match('/^[0-9A-Fa-f-]+$/D', $word) === 1
                    ? '?' : preg_replace('/[0-9.,]+/', '?', $word);
                $i += strlen($word);
                $afterWord = true;
            } else {
                $out .= $c;
                $i++;
                $afterWord = false;
            }
        }

        return $cut ? substr($out, 0, -40) : $out;
    }
}
