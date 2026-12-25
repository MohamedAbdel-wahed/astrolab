<x-astrolab::layout title="Nginx errors">
    <x-astrolab::head title="Nginx errors" />
    @if ($found === null)
        <x-astrolab::command run="php artisan astrolab:nginx /var/log/nginx/error.log{{ $user }}">Shows this nginx error log here. Put in the path of yours.</x-astrolab::command>
    @else
        <x-astrolab::command run="php artisan astrolab:nginx{{ $user }}">Finds your nginx error log{{ $user === '' ? '' : ', lets the website read it,' }} and shows its errors here. It asks you before it changes anything.</x-astrolab::command>
    @endif
</x-astrolab::layout>
