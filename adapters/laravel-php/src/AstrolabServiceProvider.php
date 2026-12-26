<?php

declare(strict_types=1);

namespace Astrolab;

use Astrolab\Client\AutoTransport;
use Astrolab\Client\CliTransport;
use Astrolab\Client\SocketTransport;
use Astrolab\Client\Transport;
use Astrolab\Commands\AggregateCommand;
use Astrolab\Commands\CompactCommand;
use Astrolab\Commands\DaemonCommand;
use Astrolab\Commands\DoctorCommand;
use Astrolab\Commands\InstallCommand;
use Astrolab\Commands\MakeReportCommand;
use Astrolab\Commands\NginxCommand;
use Astrolab\Commands\PasswordCommand;
use Astrolab\Commands\PruneCommand;
use Astrolab\Commands\UninstallCommand;
use Astrolab\Commands\UpdateCommand;
use Astrolab\Contracts\AstrolabClient;
use Astrolab\Http\FlushAstrolabEvents;
use Astrolab\Providers\DashboardServiceProvider;
use Astrolab\Reports\ReportRegistry;
use Astrolab\Support\Settings;
use Illuminate\Console\Scheduling\Schedule;
use Illuminate\Contracts\Foundation\Application;
use Illuminate\Contracts\Http\Kernel as HttpKernel;
use Illuminate\Queue\Events\JobExceptionOccurred;
use Illuminate\Queue\Events\JobFailed;
use Illuminate\Queue\Events\JobProcessed;
use Illuminate\Support\ServiceProvider;
use Psr\Log\LoggerInterface;

final class AstrolabServiceProvider extends ServiceProvider
{
    public function register(): void
    {
        $this->mergeConfigFrom(__DIR__.'/../config/astrolab.php', 'astrolab');

        $this->app->singleton(Settings::class, fn (Application $app): Settings => new Settings(
            (array) $app['config']->get('astrolab', []),
            $app->basePath(),
        ));

        $this->app->singleton(Transport::class, function (Application $app): Transport {
            $settings = $app->make(Settings::class);
            $logger = $app->make(LoggerInterface::class);

            $socket = new SocketTransport(
                $settings->socket(),
                $settings->connectTimeoutMs(),
                $settings->readTimeoutMs(),
                $settings->maxResponseBytes(),
                $settings->maintenanceTimeoutMs(),
            );
            $cli = new CliTransport($settings->binary(), $settings->readTimeoutMs(), $settings->maxResponseBytes(), $settings->configPath(), $settings->maintenanceTimeoutMs());

            return match ($settings->engineMode()) {
                'daemon' => $socket,
                'cli' => $cli,
                default => new AutoTransport($socket, $cli, $logger),
            };
        });

        $this->app->singleton(ReportRegistry::class, function (Application $app): ReportRegistry {
            $settings = $app->make(Settings::class);
            $store = $settings->get('cache.store', 'default');

            return new ReportRegistry(
                $app,
                $app['cache']->store($store === 'default' || $store === null ? null : (string) $store),
                $settings->reportsPath(),
                $settings->cacheKeyPrefix().':reports',
                $settings->autoDiscoverReports(),
            );
        });

        $this->app->singleton('astrolab', fn (Application $app): Astrolab => new Astrolab(
            $app->make(Transport::class),
            $app->make(Settings::class),
            $app->make(ReportRegistry::class),
            $app->make(LoggerInterface::class),
        ));
        $this->app->alias('astrolab', Astrolab::class);
        $this->app->alias('astrolab', AstrolabClient::class);

        $this->app->register(DashboardServiceProvider::class);
    }

    public function boot(): void
    {
        $this->publishes([
            __DIR__.'/../config/astrolab.php' => $this->app->configPath('astrolab.php'),
        ], 'astrolab-config');

        if ($this->app->runningInConsole()) {
            $this->commands([
                InstallCommand::class,
                MakeReportCommand::class,
                CompactCommand::class,
                AggregateCommand::class,
                PruneCommand::class,
                DaemonCommand::class,
                DoctorCommand::class,
                NginxCommand::class,
                PasswordCommand::class,
                UninstallCommand::class,
                UpdateCommand::class,
            ]);
        }

        $this->registerFlushing();
        $this->registerSchedule();
    }

    /** Read now, not through the container's singleton: booting must not fix it before the tests or another provider have set the config. */
    private function settings(): Settings
    {
        return new Settings((array) $this->app['config']->get('astrolab', []), $this->app->basePath());
    }

    /**
     * Flush the buffer once per cycle, after the response: terminable middleware for HTTP, the
     * queue's job events for workers, and the app's terminating hook for console commands.
     * flush() on an empty buffer is a no-op, so overlapping hooks cannot send anything twice.
     */
    private function registerFlushing(): void
    {
        if (! $this->settings()->enabled() || $this->app['config']->get('astrolab.ingest.flush', 'request_end') !== 'request_end') {
            return;
        }

        if ($this->app->bound(HttpKernel::class)) {
            $kernel = $this->app->make(HttpKernel::class);
            if (method_exists($kernel, 'pushMiddleware')) {
                $kernel->pushMiddleware(FlushAstrolabEvents::class);
            }
        }

        // Only if something resolved the client: a request that never called track() must not pay
        // to construct one. The no-I/O guarantee of track() is unaffected.
        $flush = function (): void {
            if ($this->app->resolved('astrolab')) {
                $this->app->make('astrolab')->flush();
            }
        };

        $events = $this->app['events'];
        $events->listen(JobProcessed::class, $flush);
        $events->listen(JobFailed::class, $flush);
        $events->listen(JobExceptionOccurred::class, $flush);

        $this->app->terminating($flush);
    }

    private function registerSchedule(): void
    {
        // Not only in the console: the dashboard's health page looks the entries up too.
        if (! $this->settings()->scheduleEnabled()) {
            return;
        }

        $this->callAfterResolving(Schedule::class, function (Schedule $schedule): void {
            $at = (string) $this->app['config']->get('astrolab.schedule.compact_at', '03:00');
            $schedule->command('astrolab:compact')->dailyAt($at)->withoutOverlapping();
            // After compaction: prune keeps any raw file that is not fully compacted. Aggregate is
            // left out while the engine does not implement it.
            $pruneAt = (string) $this->app['config']->get('astrolab.schedule.prune_at', '04:00');
            $schedule->command('astrolab:prune')->dailyAt($pruneAt)->withoutOverlapping();
        });
    }
}
