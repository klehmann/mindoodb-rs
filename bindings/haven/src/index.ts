// Stands in for `mindoodb/browser`: the same names, and the databases of a tenant come from the core.
export * from 'mindoodb/browser';
export { createCryptoAdapter } from './keys.ts';
export { BaseMindooTenantFactory, deleteLocalTenant, giveBackLocalTenants, localDatabasesOf, localTenantNames } from './tenant.ts';
export { VirtualViewFactory } from './views.ts';
