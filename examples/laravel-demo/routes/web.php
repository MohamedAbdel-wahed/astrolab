<?php

use App\Http\Controllers\DashboardController;
use Illuminate\Support\Facades\Route;

// The demo's own page, built on the package's API. The package's dashboard is at /astrolab.
Route::redirect('/', '/demo');

Route::get('/demo', DashboardController::class)
    ->middleware('can:'.config('astrolab.dashboard.gate'));
