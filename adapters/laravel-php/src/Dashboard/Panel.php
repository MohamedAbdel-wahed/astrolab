<?php

declare(strict_types=1);

namespace Astrolab\Dashboard;

use Astrolab\Exceptions\AstrolabException;
use Closure;

/** One part of a page. Each asks on its own, so one that fails says so and the others still show. */
final class Panel
{
    /**
     * @param  'ok'|'empty'|'error'  $status
     * @param  array<string, mixed>  $data
     */
    private function __construct(
        public readonly string $status,
        public readonly array $data = [],
        public readonly string $title = '',
        public readonly string $hint = '',
        public readonly string $code = '',
        public readonly ?string $detail = null,
    ) {}

    /** @param  Closure(): array<string, mixed>  $build  An empty array means there is nothing to show. */
    public static function of(Closure $build): self
    {
        try {
            $data = $build();
        } catch (AstrolabException $e) {
            $code = $e->errorCode() ?? class_basename($e);
            [$title, $hint] = self::explain($code);

            // A message may name paths: only where the application shows its errors anyway.
            return new self('error', title: $title, hint: $hint, code: $code, detail: config('app.debug') ? $e->getMessage() : null);
        }

        return $data === [] ? new self('empty') : new self('ok', $data);
    }

    /** @return array{string, string} */
    private static function explain(string $code): array
    {
        return match ($code) {
            'engine_unavailable' => ['The engine did not answer', 'Run php artisan astrolab:doctor. It names what is missing.'],
            'io_error', 'path_refused' => ['The engine cannot read this data', 'Check that the directory in config/astrolab.php exists and that the application may read it. The Health page names what it cannot read.'],
            'source_unknown' => ['The engine does not know this source', 'Run php artisan astrolab:install --engine-config after a change to config/astrolab.php.'],
            'timeout' => ['This took too long', 'Choose a shorter range, run php artisan astrolab:compact, or raise limits.timeout_ms.'],
            'limit_exceeded', 'result_too_large' => ['There is too much data for this', 'Choose a shorter range, or raise the limit in config/astrolab.php.'],
            'first_seen_unavailable' => ['Retention needs compacted data', 'Run php artisan astrolab:compact, then open this page again.'],
            'newer_engine_required' => ['This needs a newer engine', 'Update the engine binary, and restart php artisan astrolab:daemon if it runs. php artisan astrolab:doctor shows the version in use.'],
            'field_not_allowed' => ['This source does not let that field out', 'Its queryable list in config/astrolab.php leaves it out. Clear that filter.'],
            'too_busy' => ['The engine is busy', 'Wait a moment and reload.'],
            default => ['The engine refused this', 'Check the query in the report. The code below says why.'],
        };
    }
}
