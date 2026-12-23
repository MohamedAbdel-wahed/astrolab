export default function Endpoints({ rows }) {
    const slowest = Math.max(...rows.map((r) => r.p95_request_time), 0.001);

    return (
        <table className="endpoints">
            <thead>
                <tr>
                    <th scope="col">Endpoint</th>
                    <th scope="col">95th percentile</th>
                    <th scope="col">Requests</th>
                </tr>
            </thead>
            <tbody>
                {rows.map((row) => (
                    <tr key={row.endpoint}>
                        <th scope="row">{row.endpoint}</th>
                        <td>
                            <div className="timing">
                                <span>{row.p95_request_time.toFixed(2)} s</span>
                                <span className="track">
                                    <span className="bar" style={{ width: `${(row.p95_request_time / slowest) * 100}%` }} />
                                </span>
                            </div>
                        </td>
                        <td>{row.requests.toLocaleString('en')}</td>
                    </tr>
                ))}
            </tbody>
        </table>
    );
}
