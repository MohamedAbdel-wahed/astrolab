<?php

declare(strict_types=1);

use Astrolab\Http\Controllers\AssetController;
use Astrolab\Http\Controllers\DoneController;
use Astrolab\Http\Controllers\HealthController;
use Astrolab\Http\Controllers\LogController;
use Astrolab\Http\Controllers\NginxController;
use Astrolab\Http\Controllers\OverviewController;
use Astrolab\Http\Controllers\ReportController;
use Astrolab\Http\Controllers\SignInController;
use Astrolab\Http\Middleware\Authorize;
use Astrolab\Support\Settings;
use Illuminate\Support\Facades\Route;

// Loaded by DashboardServiceProvider, which adds the path, the domain, the middleware and the
// `astrolab.` name prefix.
Route::get('/', OverviewController::class)->name('overview');
Route::get('/reports', [ReportController::class, 'index'])->name('reports.index');
Route::get('/reports/{report}', [ReportController::class, 'show'])->where('report', '[a-z0-9-]+')->name('reports.show');
if ((new Settings((array) config('astrolab')))->logsEnabled()) {
    Route::get('/logs/{source?}', [LogController::class, 'index'])->where('source', '[^/]+')->name('logs');
    Route::get('/logs/{source}/{id}', [LogController::class, 'show'])->where(['source' => '[^/]+', 'id' => '.+'])->name('logs.entry');
    Route::post('/done', DoneController::class)->name('done');
    Route::get('/nginx', NginxController::class)->name('nginx');
}
Route::get('/health', HealthController::class)->name('health');
// No .css or .js in the address: many nginx sites answer those themselves, with 404 if there is no such file.
Route::get('/assets/{file}', AssetController::class)->where('file', 'style|script')->withoutMiddleware(Authorize::class)->name('asset');
// The way in, so open to all.
Route::get('/sign-in', [SignInController::class, 'show'])->withoutMiddleware(Authorize::class)->name('sign-in');
Route::post('/sign-in', [SignInController::class, 'store'])->withoutMiddleware(Authorize::class);
Route::post('/sign-out', [SignInController::class, 'destroy'])->withoutMiddleware(Authorize::class)->name('sign-out');
