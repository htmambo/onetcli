import assert from 'node:assert/strict';
import test from 'node:test';
import Fastify from 'fastify';
import { registerAuthRoutes } from './auth.js';
for (const trusted of [false, ['127.0.0.1']]) {
    test(`认证限流使用可信代理边界 ${JSON.stringify(trusted)}`, async () => {
        const app = Fastify({ logger: false, trustProxy: trusted });
        await registerAuthRoutes(app);
        try {
            // Invalid passwords avoid invoking scrypt; preHandler must still count attempts.
            for (let i = 0; i < 11; i++) {
                const res = await app.inject({ method: 'POST', url: '/api/v1/auth/login', remoteAddress: '127.0.0.1', headers: { 'x-forwarded-for': `192.0.2.${i + 1}` }, payload: { email: `user${i}@example.invalid`, password: 'x' } });
                assert.equal(res.statusCode, !trusted && i === 10 ? 429 : 400);
            }
        }
        finally {
            await app.close();
        }
    });
}
test('分布 IP 不能绕过同一账号限流', async () => {
    const app = Fastify({ logger: false, trustProxy: ['127.0.0.1'] });
    await registerAuthRoutes(app);
    try {
        for (let i = 0; i < 21; i++) {
            const res = await app.inject({ method: 'POST', url: '/api/v1/auth/login', headers: { 'x-forwarded-for': `192.0.2.${i + 1}` }, payload: { email: i % 2 ? 'USER@example.invalid' : 'user@example.invalid', password: 'x' } });
            assert.equal(res.statusCode, i === 20 ? 429 : 400);
        }
    }
    finally {
        await app.close();
    }
});
