<?php

declare(strict_types=1);

namespace Astrolab\Providers;

use Astrolab\Astrolab;
use Astrolab\Contracts\AstrolabClient;
use Astrolab\Client\AutoTransport;
use Astrolab\Client\CliTransport;
use Astrolab\Client\SocketTransport;
use Astrolab\Client\Transport;
use Astrolab\Dashboard\DashboardClient;
use Astrolab\Dashboard\Marks;
use Astrolab\Http\Middleware\Authorize;
use Astrolab\Reports\ReportRegistry;
use Astrolab\Support\Settings;
use Illuminate\Contracts\Foundation\Application;
use Illuminate\Support\Facades\Route;
use Illuminate\Support\ServiceProvider;

/** The dashboard's routes and views. AstrolabServiceProvider registers it. */
final class DashboardServiceProvider extends ServiceProvider
{
    public function register(): void
    {
        // Not in storage.root: that is the engine's, and on an old layout the website cannot write there.
        $this->app->bind(Marks::class, static fn (Application $app): Marks => new Marks($app->storagePath('app/astrolab-marks.json')));
        $this->app->bind(DashboardClient::class, function (Application $app): DashboardClient {
            $client = $app->make(AstrolabClient::class);

            // A page refreshes by itself. With engine.mode = auto and no daemon every query would
            // write a fallback warning to the log, so the dashboard asks without a logger; the
            // health page says the same thing once. A fake stays the client it is.
            if ($client instanceof Astrolab && $app->make(Transport::class) instanceof AutoTransport) {
                $settings = $app->make(Settings::class);
                $client = new Astrolab(new AutoTransport(
                    new SocketTransport($settings->socket(), $settings->connectTimeoutMs(), $settings->readTimeoutMs(), $settings->maxResponseBytes(), $settings->maintenanceTimeoutMs()),
                    new CliTransport($settings->binary(), $settings->readTimeoutMs(), $settings->maxResponseBytes(), $settings->configPath(), $settings->maintenanceTimeoutMs()),
                ), $settings, $app->make(ReportRegistry::class));
            }

            return new DashboardClient($client);
        });
    }

    public function boot(): void
    {
        $this->publishes([
            __DIR__.'/../../stubs/AstrolabServiceProvider.stub' => $this->app->path('Providers/AstrolabServiceProvider.php'),
        ], 'astrolab-provider');

        $config = (array) $this->app['config']->get('astrolab', []);
        $settings = new Settings($config, $this->app->basePath());
        if (! $settings->dashboardEnabled()) {
            return;
        }

        $this->loadViewsFrom(__DIR__.'/../../resources/views', 'astrolab');

        if ($this->app->routesAreCached()) {
            return;
        }

        $domain = $settings->get('dashboard.domain');
        Route::group([
            'domain' => is_string($domain) && $domain !== '' ? $domain : null,
            'prefix' => trim((string) $settings->get('dashboard.path', 'astrolab'), '/'),
            'middleware' => [...array_values((array) $settings->get('dashboard.middleware', ['web'])), Authorize::class],
            'as' => 'astrolab.',
        ], __DIR__.'/../../routes/dashboard.php');
    }
}
