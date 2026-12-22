<?php

use App\Http\Controllers\DashboardController;
use Illuminate\Support\Facades\Route;

Route::redirect('/', config('astrolab.dashboard.path'));

Route::get(config('astrolab.dashboard.path'), DashboardController::class)
    ->middleware('can:'.config('astrolab.dashboard.gate'));
