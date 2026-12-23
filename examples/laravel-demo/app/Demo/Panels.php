<?php

namespace App\Demo;

use Astrolab\Column;
use Astrolab\Exceptions\AstrolabException;
use Astrolab\Facades\Astrolab;
use Closure;

/**
 * Turns report results into what the dashboard draws. Every panel is `ok`, `empty` or `error`;
 * the engine has already done all the aggregation.
 */
class Panels
{
    /** @return array<string, mixed> */
    public function revenue(): array
    {
        return $this->guard(function (): array {
            $result = Astrolab::report('daily-revenue')->lastDays(30)->get();
            if ($result->rows->isEmpty()) {
                return ['status' => 'empty'];
            }

            // The engine declares the currency; the config is the fallback for faked results.
            $column = $result->meta->column('revenue');
            $declared = config('astrolab.sources.events.money.amount');
            $currency = $column?->currency ?? $declared['currency'];
            $scale = $column?->scale ?? $declared['scale'];

            $days = $result->rows->map(fn (array $row): array => [
                'day' => substr($row['bucket'], 0, 10),
                'minor' => (int) $row['revenue'],
                'amount' => $this->money((int) $row['revenue'], $scale),
                'orders' => $row['orders'],
            ])->all();
            $total = array_sum(array_column($days, 'minor'));

            return [
                'status' => 'ok',
                'currency' => $currency,
                'scale' => $scale,
                'total' => ['minor' => $total, 'amount' => $this->money($total, $scale)],
                'orders' => array_sum(array_column($days, 'orders')),
                'days' => $days,
            ];
        });
    }

    /** @return array<string, mixed> */
    public function funnel(): array
    {
        return $this->guard(function (): array {
            $rows = Astrolab::report('checkout-funnel')->lastDays(30)->get()->rows;
            if ($rows->isEmpty() || ! $rows->first()['identities']) {
                return ['status' => 'empty'];
            }

            return ['status' => 'ok', 'steps' => $rows->all()];
        });
    }

    /** @return array<string, mixed> */
    public function retention(): array
    {
        return $this->guard(function (): array {
            $rows = Astrolab::report('weekly-retention')->lastDays(90)->get()->rows;
            if ($rows->isEmpty()) {
                return ['status' => 'empty'];
            }

            return [
                'status' => 'ok',
                'offsets' => $rows->pluck('offset')->unique()->sort()->values()->all(),
                'cohorts' => $rows->groupBy('cohort')->map(fn ($cells, string $cohort): array => [
                    'week' => substr($cohort, 0, 10),
                    // Each cell counts only the customers whose day has passed; the largest is the week's.
                    'size' => $cells->max('cohort_size'),
                    'cells' => $cells->sortBy('offset')->values()->all(),
                ])->values()->all(),
            ];
        });
    }

    /** @return array<string, mixed> */
    public function endpoints(): array
    {
        return $this->guard(function (): array {
            $rows = Astrolab::logs('nginx')->slowestEndpoints(8, 'endpoint')->lastDays(30)->get()->rows;

            return $rows->isEmpty() ? ['status' => 'empty'] : ['status' => 'ok', 'rows' => $rows->all()];
        });
    }

    /**
     * The exception's message is never sent to the browser; only its stable code and our words.
     *
     * @param  Closure(): array<string, mixed>  $build
     * @return array<string, mixed>
     */
    private function guard(Closure $build): array
    {
        try {
            return $build();
        } catch (AstrolabException $e) {
            report($e);
            $code = $e->errorCode() ?? 'adapter_error';
            [$title, $hint] = match ($code) {
                'first_seen_unavailable' => [
                    'Retention is not available yet',
                    'The engine has no first_seen index yet, so it cannot tell who is new. This is expected in this version.',
                ],
                'engine_unavailable' => [
                    'The analytics engine could not be reached',
                    'Install the engine binary, then run php artisan astrolab:doctor.',
                ],
                'io_error', 'path_refused' => [
                    'The engine could not read this data',
                    'Run php artisan demo:seed and php artisan demo:nginx, then reload.',
                ],
                default => [
                    'The engine could not answer',
                    'storage/logs/laravel.log has the details. php artisan astrolab:doctor checks the setup.',
                ],
            };

            return ['status' => 'error', 'error' => ['code' => $code, 'title' => $title, 'hint' => $hint]];
        }
    }

    private function money(int $minor, int $scale): string
    {
        [$whole, $fraction] = array_pad(explode('.', Column::decimalString((string) $minor, $scale)), 2, null);
        $whole = preg_replace('/\B(?=(\d{3})+(?!\d))/', ',', $whole);

        return $fraction === null ? $whole : $whole.'.'.$fraction;
    }
}
